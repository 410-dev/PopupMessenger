//! Signing in to the user portal through an OpenID Connect server, per tenancy.
//!
//! People are remembered by `(issuer, sub)`, never by name: an SSO account opens an existing
//! account only after its owner linked it from the portal. Apps keep the protocol they have:
//! a signed-in person gets a short one-time code in the portal and enters it in the app
//! instead of a password (`device_code`).
//!
//! `/connect` registers the relay at servers that offer it (docs/sso.md), so no secret is
//! copied by hand; any other OpenID Connect server works with a client ID and secret.

use crate::admin::{self, Scope};
use crate::portal::{self, ApiErr, ConnInfo, Me};
use crate::relay::{perr, PErr};
use crate::settings::{Auth, Encryption};
use crate::store::{self, now_ms};
use crate::tenant::Tenant;
use crate::Server;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use base64::Engine;
use openidconnect::core::{
    CoreAuthDisplay, CoreAuthPrompt, CoreAuthenticationFlow, CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey,
    CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreRevocableToken,
    CoreRevocationErrorResponse, CoreTokenIntrospectionResponse, CoreTokenType,
};
use openidconnect::{
    AdditionalClaims, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields, IdTokenFields, IssuerUrl,
    Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, Scope as OidcScope, StandardErrorResponse, StandardTokenResponse,
    TokenResponse,
};
use reqwest::Url;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const COOKIE: &str = "relay_sso";
/// How long a person has at the SSO server.
const FLOW_MS: i64 = 15 * 60_000;
const MAX_FLOWS: usize = 10_000;
const CODE_MS: i64 = 10 * 60_000;
/// How long an app may ask for the answer to its sign-in.
const ANSWER_MS: i64 = 2 * 60_000;
const MAX_ANSWER: usize = 1024 * 1024;

/// What happens when someone without an account here signs in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Signup {
    /// Only accounts linked by their owners.
    Closed,
    #[default]
    Approval,
    Open,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Config {
    issuer: String,
    client_id: String,
    client_secret: String,
    signup: Signup,
    /// Address of this relay at the time of registration (`https://relay.example.com`).
    base: String,
}

fn config(tn: &Tenant) -> Option<Config> {
    store::kv_get(&tn.db(), "sso").and_then(|s| serde_json::from_str(&s).ok())
}

fn save(tn: &Tenant, c: &Config) {
    store::kv_set(&tn.db(), "sso", &serde_json::to_string(c).unwrap_or_default());
}

pub fn enabled(tn: &Tenant) -> bool {
    config(tn).is_some() && tn.settings().policy.auth == Auth::Password
}

fn callback(base: &str, tenancy: &str) -> String {
    format!("{base}/sso/{tenancy}/callback")
}

enum Kind {
    /// An admin registers this relay at `issuer`.
    Connect { issuer: String, actor: String },
    /// A person signs in, or links the SSO account to the account given here.
    Login { nonce: String, link: Option<String>, browser: String, app: String },
}

struct Flow {
    tenancy: String,
    verifier: String,
    base: String,
    expires: i64,
    kind: Kind,
}

/// Requests that people are taking to an SSO server right now, by `state`.
#[derive(Default)]
pub struct Flows(Mutex<HashMap<String, Flow>>);

impl Flows {
    fn open(&self, f: Flow) -> String {
        let state = store::token();
        self.put(&state, f);
        state
    }

    fn put(&self, state: &str, f: Flow) {
        let mut m = self.0.lock().unwrap();
        let now = now_ms();
        if m.len() >= MAX_FLOWS / 2 {
            m.retain(|_, f| f.expires > now);
        }
        // Anyone may start a sign-in; the oldest one gives way.
        if m.len() >= MAX_FLOWS {
            if let Some(k) = m.iter().min_by_key(|(_, f)| f.expires).map(|(k, _)| k.clone()) {
                m.remove(&k);
            }
        }
        m.insert(state.to_string(), f);
    }

    fn take(&self, state: &str) -> Option<Flow> {
        self.0.lock().unwrap().remove(state).filter(|f| f.expires > now_ms())
    }
}

// ---------------------------------------------------------------- talking to the SSO server

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Extra {
    #[serde(default)]
    login_id: String,
}
impl AdditionalClaims for Extra {}
type Fields = IdTokenFields<Extra, EmptyExtraTokenFields, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm>;
type Tokens = StandardTokenResponse<Fields, CoreTokenType>;
type Client<A, D, I, R, T, U> = openidconnect::Client<
    Extra, CoreAuthDisplay, CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJsonWebKey, CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>, Tokens, CoreTokenIntrospectionResponse, CoreRevocableToken,
    CoreRevocationErrorResponse, A, D, I, R, T, U>;

macro_rules! client {
    ($c:expr, $m:expr, $redirect:expr) => {
        Client::from_provider_metadata($m, ClientId::new($c.client_id.clone()), Some(ClientSecret::new($c.client_secret.clone())))
            .set_redirect_uri(RedirectUrl::new($redirect).map_err(|e| Fail::new("server", e))?)
    };
}

/// `code` is what the portal explains (`SSO_ERRORS` in user.js); `detail` goes to the server log.
struct Fail {
    code: &'static str,
    detail: String,
}

impl Fail {
    fn new(code: &'static str, detail: impl std::fmt::Display) -> Fail {
        Fail { code, detail: detail.to_string() }
    }
}

pub(crate) fn http() -> Result<&'static reqwest::Client, String> {
    static HTTP: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    HTTP.get_or_init(|| {
        use tokio_rustls::rustls;
        let mut roots = rustls::RootCertStore::empty();
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_root_certificates(roots)
            .with_no_client_auth();
        reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            // Tenancy admins choose the address: it must not lead anywhere else.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .user_agent("PopupMessenger-Relay")
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

async fn body(mut r: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while let Some(c) = r.chunk().await.map_err(|e| e.to_string())? {
        if out.len() + c.len() > MAX_ANSWER {
            return Err("answer too large".into());
        }
        out.extend_from_slice(&c);
    }
    Ok(out)
}

#[derive(Debug)]
struct SendError(String);
impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SendError {}

type Reply = Pin<Box<dyn Future<Output = Result<openidconnect::HttpResponse, SendError>> + Send>>;

/// The HTTP client in the form openidconnect asks for.
fn send(req: openidconnect::HttpRequest) -> Reply {
    Box::pin(async move {
        let e = |e: String| SendError(e);
        let (parts, sent) = req.into_parts();
        let r = http()
            .map_err(e)?
            .request(parts.method, parts.uri.to_string())
            .headers(parts.headers)
            .body(sent)
            .send()
            .await
            .map_err(|x| e(x.to_string()))?;
        let mut out = openidconnect::http::Response::builder().status(r.status());
        for (k, v) in r.headers() {
            out = out.header(k, v);
        }
        out.body(body(r).await.map_err(e)?).map_err(|x| e(x.to_string()))
    })
}

/// The server's description with its keys, read again after five minutes so key changes are picked up.
async fn metadata(issuer: &str) -> Result<CoreProviderMetadata, String> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, CoreProviderMetadata)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, m)) = cache.lock().unwrap().get(issuer) {
        if at.elapsed() < Duration::from_secs(300) {
            return Ok(m.clone());
        }
    }
    let url = IssuerUrl::new(issuer.to_string()).map_err(|e| e.to_string())?;
    let m = CoreProviderMetadata::discover_async(url, &send).await.map_err(|e| format!("discovery: {e:?}"))?;
    let mut c = cache.lock().unwrap();
    c.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(300));
    c.insert(issuer.to_string(), (Instant::now(), m.clone()));
    Ok(m)
}

// ---------------------------------------------------------------- portal: signing in

fn to(url: &str, cookies: &[String]) -> Response {
    let mut r = (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, url), (header::CACHE_CONTROL, "no-store"), (header::REFERRER_POLICY, "no-referrer")],
    )
        .into_response();
    for c in cookies {
        if let Ok(v) = c.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

/// Lax, because the browser comes back from another site.
fn browser_cookie(value: &str, secure: bool) -> String {
    let age = if value.is_empty() { 0 } else { FLOW_MS / 1000 };
    format!("{COOKIE}={value}; HttpOnly; SameSite=Lax; Path=/sso; Max-Age={age}{}", if secure { "; Secure" } else { "" })
}

fn failed(f: Fail, secure: bool) -> Response {
    eprintln!("sso: {}: {}", f.code, f.detail);
    to(&format!("/?sso={}", f.code), &[browser_cookie("", secure)])
}

/// Where to send the browser, and the cookie value that ties the answer to it.
async fn begin(server: &Server, tn: &Tenant, link: Option<String>, app: String) -> Result<(String, String), Fail> {
    let c = config(tn).filter(|_| enabled(tn)).ok_or_else(|| Fail::new("off", &tn.id))?;
    let m = metadata(&c.issuer).await.map_err(|e| Fail::new("unreachable", e))?;
    let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
    let (url, state, nonce) = client!(c, m, callback(&c.base, &tn.id))
        .authorize_url(CoreAuthenticationFlow::AuthorizationCode, CsrfToken::new_random, Nonce::new_random)
        .add_scope(OidcScope::new("profile".into()))
        .set_pkce_challenge(challenge)
        .url();
    let browser = store::token();
    server.sso.put(
        state.secret(),
        Flow {
            tenancy: tn.id.clone(),
            verifier: verifier.secret().clone(),
            base: c.base,
            expires: now_ms() + FLOW_MS,
            kind: Kind::Login { nonce: nonce.secret().clone(), link, app, browser: store::sha256_hex(browser.as_bytes()) },
        },
    );
    Ok((url.to_string(), browser))
}

#[derive(Deserialize)]
pub struct LoginQ {
    /// Blank: the unmigrated tenancy.
    #[serde(default)]
    tenancy: String,
    #[serde(default)]
    again: String,
    /// An app waiting to be signed in (`app_begin`).
    #[serde(default)]
    app: String,
}

pub async fn login(State(server): State<Arc<Server>>, Extension(c): Extension<ConnInfo>, h: HeaderMap, Query(q): Query<LoginQ>) -> Response {
    let sec = portal::secure(&server, &c, &h);
    let id = q.tenancy.trim().to_lowercase();
    let tn = if id.is_empty() { Some(server.unmigrated()) } else { server.tenant(&id) };
    let Some((tn, conf)) = tn.filter(|t| enabled(t)).and_then(|t| config(&t).map(|c| (t, c))) else {
        return failed(Fail::new("off", id), sec);
    };
    if !sec && tn.settings().policy.encryption != Encryption::Plain {
        return failed(Fail::new("insecure", &tn.id), sec);
    }
    let app = if valid_code(&q.app) { q.app } else { String::new() };
    // The answer arrives at the registered address, so the cookie must be set there.
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if conf.base.split_once("://").map(|x| x.1) != Some(host) {
        if !q.again.is_empty() {
            return failed(Fail::new("address", format!("host {host:?}, registered {}", conf.base)), sec);
        }
        return to(&format!("{}/sso/login?tenancy={}&again=1&app={app}", conf.base, tn.id), &[]);
    }
    match begin(&server, &tn, None, app.clone()).await {
        Ok((url, browser)) => to(&url, &[browser_cookie(&browser, sec)]),
        // Someone signing in an app can still do so with their password.
        Err(f) if !app.is_empty() => {
            eprintln!("sso: {}: {}", f.code, f.detail);
            to(&format!("/?sso={}&app={app}", f.code), &[browser_cookie("", sec)])
        }
        Err(f) => failed(f, sec),
    }
}

#[derive(Deserialize)]
pub struct Answer {
    #[serde(default)]
    code: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    error: String,
    #[serde(default)]
    iss: String,
}

pub async fn answer(
    State(server): State<Arc<Server>>,
    Extension(c): Extension<ConnInfo>,
    h: HeaderMap,
    Path(tenancy): Path<String>,
    Query(q): Query<Answer>,
) -> Response {
    let sec = portal::secure(&server, &c, &h);
    let ip = portal::client_ip(&server, &c, &h);
    match finish(&server, &h, &tenancy, q, &ip).await {
        Ok(Some((tn, account, username, app))) => {
            let cookie = portal::open_session(&server, &tn, &account, &username, sec, true);
            // Someone signing in an app still has to approve it there (user.js).
            let next = if app.is_empty() { "/".to_string() } else { format!("/?app={app}") };
            to(&next, &[cookie, browser_cookie("", sec)])
        }
        Ok(None) => to("/?sso=linked", &[browser_cookie("", sec)]),
        Err(f) => failed(f, sec),
    }
}

/// The account that signed in, or `None` when the SSO account was linked to a signed-in one.
async fn finish(server: &Server, h: &HeaderMap, tenancy: &str, q: Answer, ip: &str) -> Result<Option<(Arc<Tenant>, String, String, String)>, Fail> {
    let state = |d: &str| Fail::new("state", d);
    let flow = server.sso.take(&q.state).ok_or_else(|| state("unknown state"))?;
    let Kind::Login { nonce, link, browser, app } = flow.kind else { return Err(state("not a sign-in")) };
    let mine = portal::cookie(h, COOKIE).is_some_and(|v| store::sha256_hex(v.as_bytes()) == browser);
    if !mine || flow.tenancy != tenancy {
        return Err(state("started in another browser"));
    }
    if !q.error.is_empty() || q.code.is_empty() {
        return Err(Fail::new("denied", q.error.chars().take(100).collect::<String>()));
    }
    let tn = server.tenant(tenancy).filter(|t| enabled(t)).ok_or_else(|| Fail::new("off", tenancy))?;
    let c = config(&tn).ok_or_else(|| Fail::new("off", tenancy))?;
    let m = metadata(&c.issuer).await.map_err(|e| Fail::new("unreachable", e))?;
    let client = client!(c, m, callback(&flow.base, &tn.id));
    let tokens = client
        .exchange_code(AuthorizationCode::new(q.code))
        .map_err(|e| Fail::new("server", e))?
        .set_pkce_verifier(PkceCodeVerifier::new(flow.verifier))
        .request_async(&send)
        .await
        .map_err(|e| Fail::new("server", format!("code exchange: {e:?}")))?;
    let id_token = tokens.id_token().ok_or_else(|| Fail::new("server", "no ID token"))?;
    let claims = id_token
        .claims(&client.id_token_verifier(), &Nonce::new(nonce))
        .map_err(|e| Fail::new("server", format!("ID token: {e}")))?;
    let subject = claims.subject().as_str();
    let wanted = claims.preferred_username().map(|n| n.as_str()).unwrap_or("");
    let login_id = match claims.additional_claims().login_id.as_str() {
        "" if wanted.is_empty() => subject,
        "" => wanted,
        x => x,
    };
    let name = claims.name().and_then(|n| n.get(None)).map(|n| n.as_str()).unwrap_or(wanted);

    if let Some(account) = link {
        link_account(&tn, &account, &c.issuer, subject, login_id)?;
        return Ok(None);
    }
    let found: Option<String> = tn
        .db()
        .query_row("SELECT account FROM sso_links WHERE issuer = ?1 AND subject = ?2", [&c.issuer, subject], |r| r.get(0))
        .optional()
        .map_err(|e| Fail::new("server", e))?;
    let account = match found {
        Some(a) => a,
        None => sign_up(&tn, &c, subject, login_id, wanted, name, ip)?,
    };
    let db = tn.db();
    let (username, status): (Option<String>, String) = db
        .query_row("SELECT username, state FROM accounts WHERE id = ?1", [&account], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| Fail::new("server", e))?;
    match status.as_str() {
        "active" => {}
        "pending" => return Err(Fail::new("pending", &account)),
        _ => return Err(Fail::new("disabled", &account)),
    }
    let _ = db.execute("UPDATE sso_links SET login_id = ?1 WHERE account = ?2", params![login_id, account]);
    let username = username.unwrap_or_else(|| account.clone());
    store::audit_for(&db, &format!("user:{username}"), "user_login", &format!("web (SSO) from {ip}"), &account);
    drop(db);
    Ok(Some((tn, account, username, app)))
}

fn link_account(tn: &Tenant, account: &str, issuer: &str, subject: &str, login_id: &str) -> Result<(), Fail> {
    let db = tn.db();
    let owner: Option<String> = db
        .query_row("SELECT account FROM sso_links WHERE issuer = ?1 AND subject = ?2", [issuer, subject], |r| r.get(0))
        .optional()
        .map_err(|e| Fail::new("server", e))?;
    if owner.is_some_and(|o| o != account) {
        return Err(Fail::new("taken", login_id));
    }
    db.execute(
        "INSERT INTO sso_links (account, issuer, subject, login_id, created) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(account) DO UPDATE SET issuer = excluded.issuer, subject = excluded.subject, login_id = excluded.login_id, created = excluded.created",
        params![account, issuer, subject, login_id, now_ms()],
    )
    .map_err(|e| Fail::new("server", e))?;
    store::audit_for(&db, &format!("user:{}", username_of(&db, account)), "sso_link", login_id, account);
    Ok(())
}

fn username_of(db: &rusqlite::Connection, account: &str) -> String {
    db.query_row("SELECT COALESCE(username, id) FROM accounts WHERE id = ?1", [account], |r| r.get(0)).unwrap_or_default()
}

/// Makes the account of someone who signs in for the first time. A name someone has already gets a
/// number: the same name does not make it the same person.
fn sign_up(tn: &Tenant, c: &Config, subject: &str, login_id: &str, wanted: &str, name: &str, ip: &str) -> Result<String, Fail> {
    if c.signup == Signup::Closed {
        return Err(Fail::new("unknown", login_id));
    }
    admin::room_for_account(tn).map_err(|e| Fail::new("full", e))?;
    let state = if c.signup == Signup::Open { "active" } else { "pending" };
    let mut base: String = wanted.chars().filter(|c| c.is_alphanumeric() || "._-@".contains(*c)).take(28).collect();
    if base.chars().count() < 2 {
        base = "user".into();
    }
    let (id, now) = (store::new_id(), now_ms());
    let name: String = name.trim().chars().take(64).collect();
    let mut db = tn.db();
    let tx = db.transaction().map_err(|e| Fail::new("server", e))?;
    let mut n = 1;
    let username = loop {
        let u = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        let taken = tx
            .query_row("SELECT 1 FROM accounts WHERE username = ?1", [&u], |_| Ok(()))
            .optional()
            .map_err(|e| Fail::new("server", e))?
            .is_some();
        if !taken {
            break u;
        }
        n += 1;
        if n > 999 {
            return Err(Fail::new("server", "no free username"));
        }
    };
    // No password: the owner may not set one here, and apps are added with a device code.
    tx.execute(
        "INSERT INTO accounts (id, username, name, display, state, created, updated) VALUES (?1, ?2, ?3, ?6, ?4, ?5, ?5)",
        params![id, username, if name.is_empty() { &username } else { &name }, state, now, name],
    )
    .and_then(|_| {
        tx.execute(
            "INSERT INTO sso_links (account, issuer, subject, login_id, created) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, c.issuer, subject, login_id, now],
        )
    })
    .map_err(|e| Fail::new("server", e))?;
    store::audit_for(&tx, &format!("user:{username}"), "register", &format!("account {id} ({state}) with SSO {login_id} from {ip}"), &id);
    tx.commit().map_err(|e| Fail::new("server", e))?;
    drop(db);
    if state == "active" {
        tn.contact_changed(&id);
    }
    Ok(id)
}

// ---------------------------------------------------------------- portal: my account

type Res = Result<Json<Value>, ApiErr>;

/// The SSO part of `GET /api/me`.
pub fn mine(tn: &Tenant, account: &str) -> Value {
    let on = enabled(tn);
    let db = tn.db();
    let link: Option<String> =
        db.query_row("SELECT login_id FROM sso_links WHERE account = ?1", [account], |r| r.get(0)).optional().ok().flatten();
    json!({ "enabled": on, "login_id": link })
}

pub async fn link(State(server): State<Arc<Server>>, Extension(c): Extension<ConnInfo>, h: HeaderMap, me: Me) -> Result<Response, ApiErr> {
    let conf = config(&me.tn).ok_or_else(|| portal::bad("SSO를 쓰지 않는 Tenancy입니다"))?;
    let host = h.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    if conf.base.split_once("://").map(|x| x.1) != Some(host) {
        return Err(portal::bad(format!("{} 주소로 접속해서 연결하세요", conf.base)));
    }
    let (url, browser) = begin(&server, &me.tn, Some(me.account.clone()), String::new()).await.map_err(|f| {
        eprintln!("sso: {}: {}", f.code, f.detail);
        portal::bad("SSO 서버에 연결하지 못했습니다")
    })?;
    let cookie = browser_cookie(&browser, portal::secure(&server, &c, &h));
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "url": url }))).into_response())
}

pub async fn unlink(me: Me) -> Res {
    let db = me.tn.db();
    let has_password: bool = db
        .query_row("SELECT pass IS NOT NULL FROM accounts WHERE id = ?1", [&me.account], |r| r.get(0))
        .unwrap_or(false);
    if !has_password {
        return Err(portal::bad("비밀번호가 없는 계정이라 SSO 연결을 끊으면 로그인할 수 없습니다"));
    }
    let n = db.execute("DELETE FROM sso_links WHERE account = ?1", [&me.account]).unwrap_or(0);
    if n > 0 {
        store::audit_for(&db, &format!("user:{}", me.username), "sso_unlink", "", &me.account);
    }
    Ok(Json(json!({ "ok": true })))
}

/// A one-time code that an app accepts in place of the password.
pub async fn device_code(State(server): State<Arc<Server>>, me: Me) -> Res {
    if me.tn.settings().policy.auth != Auth::Password {
        return Err(portal::bad("이 Tenancy는 기기 코드를 쓰지 않습니다"));
    }
    let code = new_code();
    let expires = now_ms() + CODE_MS;
    me.tn.device_codes.lock().unwrap().insert(me.account.clone(), (store::sha256_hex(code.as_bytes()), expires));
    store::audit_for(&me.tn.db(), &format!("user:{}", me.username), "device_code", "", &me.account);
    let s = server.server_settings();
    Ok(Json(json!({
        "code": pretty(&code), "expires": expires, "username": me.username,
        "tenancy": if me.tn.is_unmigrated() { "" } else { &me.tn.id }, "server": s.public_url,
    })))
}

/// 12 characters without look-alikes: about 58 bits, for ten minutes, behind the login lockout.
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

fn new_code() -> String {
    use rand::Rng;
    let mut r = rand::rngs::OsRng;
    (0..12).map(|_| ALPHABET[r.gen_range(0..ALPHABET.len())] as char).collect()
}

fn pretty(code: &str) -> String {
    format!("{}-{}-{}", &code[..4], &code[4..8], &code[8..])
}

fn valid_code(c: &str) -> bool {
    c.len() == 12 && c.bytes().all(|b| ALPHABET.contains(&b))
}

// ---------------------------------------------------------------- signing an app in
//
// Like the OAuth device flow: the app opens a browser at `url` and waits. The person signs
// in there and approves the device they see, with the code the app shows, so that a link
// sent by someone else does not quietly add that someone's device. The app then gets a
// username and a one-time device code and logs in the usual way.

struct AppLogin {
    tenancy: String,
    /// Hash of the secret only the app has.
    poll: String,
    name: String,
    ip: String,
    expires: i64,
    /// `Some(None)`: refused.
    answer: Option<Option<(String, String)>>,
}

/// By code.
#[derive(Default)]
pub struct AppLogins {
    map: Mutex<HashMap<String, AppLogin>>,
    changed: tokio::sync::Notify,
}

impl AppLogins {
    fn live(&self) -> std::sync::MutexGuard<'_, HashMap<String, AppLogin>> {
        let mut m = self.map.lock().unwrap();
        m.retain(|_, a| a.expires > now_ms());
        m
    }
}

pub fn app_begin(server: &Server, tn: &Tenant, name: &str, ip: &str) -> Result<Value, PErr> {
    let c = config(tn).filter(|_| enabled(tn)).ok_or_else(|| perr("policy", "이 Tenancy는 SSO 로그인을 쓰지 않습니다"))?;
    let (code, poll, expires) = (new_code(), store::token(), now_ms() + CODE_MS);
    let mut m = server.app_logins.live();
    if m.len() >= MAX_FLOWS || m.values().filter(|a| a.ip == ip).count() >= 20 {
        return Err(perr("locked", "로그인 요청이 너무 많습니다. 잠시 뒤에 다시 시도하세요"));
    }
    m.insert(
        code.clone(),
        AppLogin {
            tenancy: tn.id.clone(),
            poll: store::sha256_hex(poll.as_bytes()),
            name: name.to_string(),
            ip: ip.to_string(),
            expires,
            answer: None,
        },
    );
    let url = format!("{}/sso/login?tenancy={}&app={code}", c.base, tn.id);
    Ok(json!({ "t": "app_login", "url": url, "code": pretty(&code), "poll": poll, "expires": expires }))
}

/// Waits up to 25 seconds for an answer; the app asks again after `pending`.
pub async fn app_wait(server: &Server, tn: &Tenant, poll: &str) -> Result<Value, PErr> {
    let hash = store::sha256_hex(poll.as_bytes());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(25);
    loop {
        let changed = server.app_logins.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable(); // before looking, so no answer is missed
        {
            // The answer stays until it expires: a phone behind its browser may have lost
            // the connection it was first given on. The code in it works once anyway.
            let m = server.app_logins.live();
            let a = m.values().find(|a| a.poll == hash && a.tenancy == tn.id);
            match &a.ok_or_else(|| perr("not_found", "로그인 요청이 만료되었습니다. 다시 시도하세요"))?.answer {
                Some(Some((user, pass))) => return Ok(json!({ "t": "app_login", "user": user, "pass": pass })),
                Some(None) => return Err(perr("auth_failed", "브라우저에서 로그인을 거부했습니다")),
                None => {}
            }
        }
        if tokio::time::timeout_at(deadline, changed).await.is_err() {
            return Ok(json!({ "t": "app_login", "pending": true }));
        }
    }
}

/// What the person is asked to approve.
pub async fn app_info(State(server): State<Arc<Server>>, me: Me, Path(code): Path<String>) -> Res {
    let m = server.app_logins.live();
    let a = m
        .get(&code)
        .filter(|a| a.tenancy == me.tn.id && a.answer.is_none())
        .ok_or_else(|| portal::bad("앱 로그인 요청이 없거나 만료되었습니다. 앱에서 다시 시도하세요"))?;
    Ok(Json(json!({ "code": pretty(&code), "name": a.name, "ip": a.ip, "username": me.username, "tenancy": me.tn.name() })))
}

#[derive(Deserialize)]
pub struct Approve {
    allow: bool,
}

pub async fn app_answer(State(server): State<Arc<Server>>, me: Me, Path(code): Path<String>, Json(r): Json<Approve>) -> Res {
    let mut m = server.app_logins.live();
    let a = m
        .get_mut(&code)
        .filter(|a| a.tenancy == me.tn.id && a.answer.is_none())
        .ok_or_else(|| portal::bad("앱 로그인 요청이 없거나 만료되었습니다. 앱에서 다시 시도하세요"))?;
    a.answer = Some(r.allow.then(|| {
        let pass = new_code();
        let until = now_ms() + CODE_MS;
        me.tn.device_codes.lock().unwrap().insert(me.account.clone(), (store::sha256_hex(pass.as_bytes()), until));
        (me.username.clone(), pass)
    }));
    a.expires = now_ms() + ANSWER_MS;
    let detail = format!("{} from {}: {}", a.name, a.ip, if r.allow { "allowed" } else { "refused" });
    drop(m);
    store::audit_for(&me.tn.db(), &format!("user:{}", me.username), "app_login", &detail, &me.account);
    server.app_logins.changed.notify_waiters();
    Ok(Json(json!({ "ok": true })))
}

/// Whether `pass` is the account's device code. A right one is used up.
pub fn take_device_code(tn: &Tenant, account: &str, pass: &str) -> bool {
    let code: String = pass.chars().filter(|c| !c.is_whitespace() && *c != '-').flat_map(char::to_lowercase).take(64).collect();
    let mut m = tn.device_codes.lock().unwrap();
    m.retain(|_, (_, expires)| *expires > now_ms());
    let ok = m.get(account).is_some_and(|(hash, _)| *hash == store::sha256_hex(code.as_bytes()));
    if ok {
        m.remove(account);
    }
    ok
}

// ---------------------------------------------------------------- admin

type AdminRes = Result<Json<Value>, admin::ApiErr>;

/// The relay's own origin from the server settings; sign-ins come back there.
fn own_base(server: &Server) -> Result<String, admin::ApiErr> {
    let s = server.server_settings();
    let missing = || admin::bad("먼저 서버 설정 > 외부 공개의 \"사용자 접속 주소\"에 https:// 주소를 넣어야 합니다 (서버 총괄 관리자)");
    let u = Url::parse(s.public_url.trim()).map_err(|_| missing())?;
    if !(u.scheme() == "https" || (u.scheme() == "http" && is_local(&u))) {
        return Err(missing());
    }
    if !s.user_portal {
        return Err(admin::bad("서버 설정에서 사용자 웹 포털을 켜야 SSO를 쓸 수 있습니다"));
    }
    Ok(u.origin().ascii_serialization())
}

fn is_local(u: &Url) -> bool {
    matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// `https://…` only. Server admins may also use this machine's own `http://localhost`.
fn issuer_address(text: &str, server_admin: bool) -> Result<String, admin::ApiErr> {
    let text = text.trim();
    let text = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    Url::parse(&text)
        .ok()
        .filter(|u| u.scheme() == "https" || (server_admin && u.scheme() == "http" && is_local(u)))
        .filter(|u| u.host_str().is_some() && u.username().is_empty() && u.password().is_none() && u.query().is_none() && u.fragment().is_none())
        .ok_or_else(|| admin::bad("SSO 서버 주소는 https://로 시작해야 합니다"))?;
    Ok(text)
}

fn status(server: &Server, tn: &Tenant) -> Value {
    let base = own_base(server);
    let linked: i64 = tn.db().query_row("SELECT COUNT(*) FROM sso_links", [], |r| r.get(0)).unwrap_or(0);
    let c = config(tn);
    json!({
        "connected": c.is_some(),
        "issuer": c.as_ref().map(|c| &c.issuer), "client_id": c.as_ref().map(|c| &c.client_id),
        "signup": c.as_ref().map(|c| c.signup).unwrap_or_default(),
        // Registered at an address this relay no longer has.
        "stale": c.as_ref().is_some_and(|c| base.as_ref().is_ok_and(|b| *b != c.base)),
        "callback": base.as_ref().ok().map(|b| callback(b, &tn.id)),
        "problem": base.err().map(|e| e.message().to_string()),
        "password_auth": tn.settings().policy.auth == Auth::Password,
        "linked": linked,
    })
}

pub async fn get(Scope { server, tn, .. }: Scope) -> AdminRes {
    Ok(Json(status(&server, &tn)))
}

#[derive(Deserialize)]
pub struct ConnectReq {
    issuer: String,
}

/// Sends the admin's browser to the SSO server, where someone in charge there approves the relay.
pub async fn connect(Scope { server, tn, admin: a }: Scope, Json(r): Json<ConnectReq>) -> AdminRes {
    let base = own_base(&server)?;
    let issuer = issuer_address(&r.issuer, a.is_server())?.trim_end_matches('/').to_string();
    metadata(&issuer).await.map_err(|e| {
        eprintln!("sso: {e}");
        admin::bad("이 주소에서 SSO 서버를 찾지 못했습니다")
    })?;
    let verifier = store::token();
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = server.sso.open(Flow {
        tenancy: tn.id.clone(),
        verifier,
        base: base.clone(),
        expires: now_ms() + FLOW_MS,
        kind: Kind::Connect { issuer: issuer.clone(), actor: a.actor() },
    });
    // The name tells tenancies apart in the SSO server's list; each has its own callback address.
    let name: String = if tn.is_unmigrated() { "PopupMessenger".into() } else { format!("PopupMessenger · {}", tn.name()).chars().take(60).collect() };
    let mut url = Url::parse(&format!("{issuer}/connect")).map_err(|e| admin::bad(e.to_string()))?;
    url.query_pairs_mut()
        .append_pair("name", &name)
        .append_pair("launch_url", &format!("{base}/"))
        .append_pair("redirect_uri", &callback(&base, &tn.id))
        .append_pair("return_to", &format!("{base}/sso/connected"))
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge);
    Ok(Json(json!({ "url": url.to_string() })))
}

/// The approval arrives at the relay's public address, usually another one than the admin page has.
/// `state` was handed only to the admin who asked, which is what ties the two together.
pub async fn connected(State(server): State<Arc<Server>>, Query(q): Query<Answer>) -> Response {
    match collect(&server, q).await {
        Ok(()) => to("/?sso=connected", &[]),
        Err(f) => {
            eprintln!("sso: {}: {}", f.code, f.detail);
            to(&format!("/?sso={}", f.code), &[])
        }
    }
}

async fn collect(server: &Server, q: Answer) -> Result<(), Fail> {
    let flow = server.sso.take(&q.state).ok_or_else(|| Fail::new("state", "unknown state"))?;
    let Kind::Connect { issuer, actor } = flow.kind else { return Err(Fail::new("state", "not a connection")) };
    if q.iss.trim_end_matches('/') != issuer {
        return Err(Fail::new("state", "answer from another server"));
    }
    if !q.error.is_empty() || q.code.is_empty() {
        return Err(Fail::new("denied", q.error.chars().take(100).collect::<String>()));
    }
    let tn = server.tenant(&flow.tenancy).ok_or_else(|| Fail::new("state", "tenancy is gone"))?;
    #[derive(Deserialize)]
    struct Given {
        issuer: String,
        client_id: String,
        client_secret: String,
    }
    let e = |e: String| Fail::new("server", format!("connect: {e}"));
    let r = http()
        .map_err(e)?
        .post(format!("{issuer}/connect/token"))
        .form(&[("code", q.code.as_str()), ("code_verifier", &flow.verifier)])
        .send()
        .await
        .map_err(|x| e(x.to_string()))?;
    if !r.status().is_success() {
        return Err(e(format!("HTTP {}", r.status())));
    }
    let g: Given = serde_json::from_slice(&body(r).await.map_err(e)?).map_err(|x| e(x.to_string()))?;
    if g.issuer.trim_end_matches('/') != issuer {
        return Err(e("another issuer".into()));
    }
    let signup = config(&tn).map(|c| c.signup).unwrap_or_default();
    save(&tn, &Config { issuer: g.issuer, client_id: g.client_id, client_secret: g.client_secret, signup, base: flow.base });
    store::audit(&tn.db(), &actor, "sso_connect", &issuer);
    Ok(())
}

#[derive(Deserialize)]
pub struct Manual {
    issuer: Option<String>,
    client_id: Option<String>,
    /// Blank keeps the present one.
    client_secret: Option<String>,
    signup: Option<Signup>,
}

/// Changes who may sign up, or takes a client ID and secret made by hand at any OpenID Connect server.
pub async fn put(Scope { server, tn, admin: a }: Scope, Json(m): Json<Manual>) -> AdminRes {
    let old = config(&tn);
    let text = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let (client_id, secret) = (text(m.client_id), text(m.client_secret));
    let signup = m.signup.or(old.as_ref().map(|c| c.signup)).unwrap_or_default();
    let new = match (text(m.issuer), old) {
        (None, Some(o)) => Config { signup, ..o },
        (None, None) => return Err(admin::bad("SSO 서버 주소를 입력하세요")),
        (Some(i), old) => {
            let issuer = issuer_address(&i, a.is_server())?;
            let client_id = client_id.ok_or_else(|| admin::bad("클라이언트 ID를 입력하세요"))?;
            // A secret goes only to the server it was entered for.
            let kept = old.filter(|o| o.issuer == issuer && o.client_id == client_id).map(|o| o.client_secret);
            let client_secret = secret.or(kept).ok_or_else(|| admin::bad("클라이언트 비밀값을 입력하세요"))?;
            metadata(&issuer).await.map_err(|e| {
                eprintln!("sso: {e}");
                admin::bad("이 주소에서 SSO 서버를 찾지 못했습니다")
            })?;
            Config { issuer, client_id, client_secret, signup, base: own_base(&server)? }
        }
    };
    save(&tn, &new);
    store::audit(&tn.db(), &a.actor(), "sso_settings", &format!("{} ({}), signup {:?}", new.issuer, new.client_id, new.signup));
    Ok(Json(status(&server, &tn)))
}

/// Turns SSO off. Links stay, so connecting the same server again finds the same people.
pub async fn remove(Scope { server, tn, admin: a }: Scope) -> AdminRes {
    let _ = tn.db().execute("DELETE FROM kv WHERE k = 'sso'", []);
    server.user_sessions.lock().unwrap().retain(|_, s| !(s.sso && s.tenancy == tn.id));
    store::audit(&tn.db(), &a.actor(), "sso_disconnect", "");
    Ok(Json(status(&server, &tn)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_addresses() {
        let ok = |t: &str, s| issuer_address(t, s).ok();
        assert_eq!(ok(" auth.example ", false).as_deref(), Some("https://auth.example"));
        assert_eq!(ok("https://x.example/realms/a/", false).as_deref(), Some("https://x.example/realms/a/"));
        assert!(ok("http://localhost:1", true).is_some() && ok("http://localhost:1", false).is_none());
        for wrong in ["http://auth.example", "", "https://a@b.example", "https://a.example/?q", "ftp://a.example"] {
            assert!(ok(wrong, true).is_none(), "{wrong}");
        }
    }

    #[test]
    fn codes_are_easy_to_type() {
        let c = new_code();
        assert!(c.len() == 12 && c.bytes().all(|b| ALPHABET.contains(&b)));
        assert_eq!(pretty("abcdefghjkmn"), "abcd-efgh-jkmn");
        assert!(valid_code(&c) && !valid_code("abc") && !valid_code("abcdefghjkm&"));
    }
}
