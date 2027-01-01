//! Push notifications for phones whose app is closed (protocol 12).
//!
//! Off until the operator provides credentials:
//!
//! - Android: `PUSH_FCM_KEY` = path of a Firebase service account key (JSON).
//! - iOS: `PUSH_APNS_KEY` = path of an APNs auth key (.p8), with `PUSH_APNS_KEY_ID`,
//!   `PUSH_APNS_TEAM_ID`, optional `PUSH_APNS_TOPIC` (bundle ID) and
//!   `PUSH_APNS_SANDBOX=1` for development builds.
//!
//! A chat's notification shows what was written, so Google and Apple get the beginning of
//! it. Not where messages are end-to-end encrypted (this server cannot read them), and not
//! for notes: there they only learn that something arrived and who sent it.
//!
//! While someone uses the app on a computer (`Hub::is_active`) their phones are not pushed
//! chats. What came meanwhile and is still unread when they stop is pushed then, one
//! notification per room (`release`).

use crate::store::now_ms;
use crate::tenant::Tenant;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ring::signature::{EcdsaKeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256};
use rusqlite::params;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Characters of a message in its notification.
const PREVIEW: usize = 200;
/// Messages listed in the notification of what came while the app was in use, and the
/// characters of each.
const HELD_LINES: usize = 8;
const HELD_LINE: usize = 80;
const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";

struct Fcm {
    email: String,
    key: RsaKeyPair,
    token_uri: String,
    /// Messages are posted here.
    url: String,
    access: Mutex<(String, i64)>,
}

struct Apns {
    key: EcdsaKeyPair,
    key_id: String,
    team: String,
    topic: String,
    host: &'static str,
    jwt: Mutex<(String, i64)>,
}

#[derive(Default)]
struct Push {
    fcm: Option<Fcm>,
    apns: Option<Apns>,
}

fn pem(text: &str) -> Result<Vec<u8>, String> {
    let b64: String = text.lines().filter(|l| !l.starts_with("-----")).map(str::trim).collect();
    STANDARD.decode(b64).map_err(|_| "not a PEM key".into())
}

impl Fcm {
    fn parse(text: &str, api: &str) -> Result<Fcm, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let get = |k: &str| v[k].as_str().map(str::to_string).ok_or(format!("no {k} in the service account key"));
        Ok(Fcm {
            email: get("client_email")?,
            key: RsaKeyPair::from_pkcs8(&pem(&get("private_key")?)?).map_err(|e| e.to_string())?,
            token_uri: get("token_uri")?,
            url: format!("{api}/v1/projects/{}/messages:send", get("project_id")?),
            access: Mutex::default(),
        })
    }

    fn assertion(&self, now: i64) -> Result<String, String> {
        let claims = json!({ "iss": self.email, "scope": SCOPE, "aud": self.token_uri, "iat": now, "exp": now + 3600 });
        let text = signing_input(&json!({ "alg": "RS256", "typ": "JWT" }), &claims);
        let mut sig = vec![0; self.key.public().modulus_len()];
        self.key
            .sign(&RSA_PKCS1_SHA256, &ring::rand::SystemRandom::new(), text.as_bytes(), &mut sig)
            .map_err(|_| "signing failed")?;
        Ok(format!("{text}.{}", URL_SAFE_NO_PAD.encode(sig)))
    }

    async fn token(&self) -> Result<String, String> {
        let now = now_ms() / 1000;
        {
            let a = self.access.lock().unwrap();
            if a.1 > now + 60 {
                return Ok(a.0.clone());
            }
        }
        let r = http()?
            .post(&self.token_uri)
            .form(&[("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"), ("assertion", &self.assertion(now)?)])
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let ok = r.status().is_success();
        let v: Value = r.json().await.map_err(|e| e.to_string())?;
        let t = v["access_token"].as_str().filter(|_| ok).ok_or(format!("no access token: {}", v["error"]))?.to_string();
        *self.access.lock().unwrap() = (t.clone(), now + v["expires_in"].as_i64().unwrap_or(3600));
        Ok(t)
    }

    /// `Ok(false)`: the phone no longer has this token.
    async fn send(&self, token: &str, n: &Note) -> Result<bool, String> {
        let body = json!({ "message": {
            "token": token,
            "notification": { "title": n.title, "body": n.body },
            "data": n.data(),
            "android": { "priority": "HIGH", "collapse_key": n.tag, "notification": { "channel_id": "messages", "tag": n.tag } },
        }});
        let r = http()?.post(&self.url).bearer_auth(self.token().await?).json(&body).send().await.map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        if status == 200 {
            return Ok(true);
        }
        let v: Value = r.json().await.unwrap_or_default();
        let gone = v["error"]["details"].as_array().into_iter().flatten().any(|d| d["errorCode"] == "UNREGISTERED");
        if status == 404 || gone {
            return Ok(false);
        }
        Err(format!("FCM {status}: {}", v["error"]["message"]))
    }
}

impl Apns {
    fn new(key: &str, key_id: String, team: String, topic: String, sandbox: bool) -> Result<Apns, String> {
        let rng = ring::rand::SystemRandom::new();
        Ok(Apns {
            key: EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pem(key)?, &rng).map_err(|e| e.to_string())?,
            key_id,
            team,
            topic,
            host: if sandbox { "https://api.sandbox.push.apple.com" } else { "https://api.push.apple.com" },
            jwt: Mutex::default(),
        })
    }

    /// Apple wants the same token used for 20 to 60 minutes.
    fn token(&self) -> Result<String, String> {
        let now = now_ms() / 1000;
        let mut j = self.jwt.lock().unwrap();
        if j.1 < now - 2400 {
            let text = signing_input(&json!({ "alg": "ES256", "kid": self.key_id }), &json!({ "iss": self.team, "iat": now }));
            let sig = self.key.sign(&ring::rand::SystemRandom::new(), text.as_bytes()).map_err(|_| "signing failed")?;
            *j = (format!("{text}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())), now);
        }
        Ok(j.0.clone())
    }

    async fn send(&self, token: &str, n: &Note) -> Result<bool, String> {
        let mut body = json!({ "aps": { "alert": { "title": n.title, "body": n.body }, "sound": "default", "thread-id": n.thread } });
        for (k, v) in n.data().as_object().into_iter().flatten() {
            body[k] = v.clone();
        }
        let r = http()?
            .post(format!("{}/3/device/{token}", self.host))
            .bearer_auth(self.token()?)
            .header("apns-topic", &self.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .json(&body)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        if status == 200 {
            return Ok(true);
        }
        let v: Value = r.json().await.unwrap_or_default();
        if status == 410 || v["reason"] == "BadDeviceToken" {
            return Ok(false);
        }
        Err(format!("APNs {status}: {}", v["reason"]))
    }
}

fn signing_input(header: &Value, claims: &Value) -> String {
    format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()))
}

fn http() -> Result<&'static reqwest::Client, String> {
    crate::sso::http()
}

fn from_env() -> Push {
    let var = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    let read = |p: String| std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"));
    let report = |what: &str, e: String| eprintln!("push: {what} is off: {e}");
    let fcm = var("PUSH_FCM_KEY").and_then(|p| {
        let api = var("PUSH_FCM_API").unwrap_or_else(|| "https://fcm.googleapis.com".into());
        read(p).and_then(|t| Fcm::parse(&t, &api)).map_err(|e| report("FCM", e)).ok()
    });
    let apns = var("PUSH_APNS_KEY").and_then(|p| {
        let need = |k: &str| var(k).ok_or(format!("{k} is not set"));
        let make = || {
            let topic = var("PUSH_APNS_TOPIC").unwrap_or_else(|| "com.popupmessenger.mobile".into());
            Apns::new(&read(p)?, need("PUSH_APNS_KEY_ID")?, need("PUSH_APNS_TEAM_ID")?, topic, var("PUSH_APNS_SANDBOX").is_some())
        };
        make().map_err(|e| report("APNs", e)).ok()
    });
    Push { fcm, apns }
}

fn push() -> &'static Push {
    static PUSH: OnceLock<Push> = OnceLock::new();
    PUSH.get_or_init(from_env)
}

/// Platforms this server can reach, for `hello`: "fcm", "apns".
pub fn platforms() -> Vec<&'static str> {
    let p = push();
    [p.fcm.as_ref().map(|_| "fcm"), p.apns.as_ref().map(|_| "apns")].into_iter().flatten().collect()
}

struct Note {
    title: String,
    body: String,
    kind: &'static str,
    tenancy: String,
    room: String,
    /// Later notifications of the same kind replace earlier ones (Android).
    tag: String,
    /// Shown together (iOS).
    thread: String,
}

impl Note {
    /// Tells the app what to open.
    fn data(&self) -> Value {
        json!({ "kind": self.kind, "tenancy": self.tenancy, "room": self.room })
    }
}

/// Remembers (or with an empty token forgets) where a device's app gets its push.
pub fn register(tn: &Tenant, device: &str, platform: &str, token: &str) -> Result<(), String> {
    if !token.is_empty() && (!["fcm", "apns"].contains(&platform) || token.len() > 4096 || !token.is_ascii()) {
        return Err("푸시 토큰이 올바르지 않습니다".into());
    }
    let c = tn.db();
    let r = if token.is_empty() {
        c.execute("DELETE FROM push_tokens WHERE device = ?1", [device])
    } else {
        c.execute(
            "INSERT INTO push_tokens (device, platform, token, updated) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(device) DO UPDATE SET platform = excluded.platform, token = excluded.token, updated = excluded.updated",
            params![device, platform, token, now_ms()],
        )
    };
    r.map(|_| ()).map_err(|e| e.to_string())
}

/// What a chat message says, shortened; without text the names of its files.
fn preview(body: &Value) -> String {
    let text = body["text"].as_str().unwrap_or("").trim();
    let names: Vec<&str> = body["names"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let s = if text.is_empty() { names.join(", ") } else { text.to_string() };
    if is_secret(body) || s.is_empty() {
        return "새 메시지를 보냈습니다".into();
    }
    // Google and Apple take 4 KB for everything.
    if s.chars().count() > PREVIEW { s.chars().take(PREVIEW).chain(['…']).collect() } else { s }
}

fn is_secret(body: &Value) -> bool {
    body["enc"].as_str().unwrap_or("none") != "none"
}

/// Title and text for messages (sender, body), the oldest first.
fn digest(msgs: &[(String, Value)]) -> (String, String) {
    let mut who: Vec<&str> = Vec::new();
    for (n, _) in msgs {
        if !who.contains(&n.as_str()) {
            who.push(n);
        }
    }
    let title = if who.len() > 2 { format!("{}, {} 외 {}명", who[0], who[1], who.len() - 2) } else { who.join(", ") };
    if let [(_, body)] = msgs {
        return (title, preview(body));
    }
    if msgs.iter().all(|m| is_secret(&m.1)) {
        return (title, format!("새 메시지 {}개", msgs.len()));
    }
    let skipped = msgs.len().saturating_sub(HELD_LINES);
    let mut lines = Vec::new();
    if skipped > 0 {
        lines.push(format!("이전 메시지 {skipped}개"));
    }
    for (name, body) in &msgs[skipped..] {
        let text = preview(body).split_whitespace().collect::<Vec<_>>().join(" ");
        let text: String = if text.chars().count() > HELD_LINE { text.chars().take(HELD_LINE).chain(['…']).collect() } else { text };
        lines.push(if who.len() > 1 { format!("{name}: {text}") } else { text });
    }
    (title, lines.join("\n"))
}

/// The account's apps are no longer in use: its phones learn of what came meanwhile and
/// was not read.
pub fn release(tn: &Tenant, account: &str) {
    let mut out: Vec<(String, Vec<(String, Value)>)> = Vec::new();
    {
        let c = tn.db();
        let rooms: Vec<(String, i64)> = c
            .prepare_cached("SELECT room, MAX(held, read + 1, cleared + 1) FROM room_members WHERE account = ?1 AND held > 0 AND muted = 0")
            .and_then(|mut st| st.query_map([account], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default();
        let _ = c.execute("UPDATE room_members SET held = 0 WHERE account = ?1 AND held > 0", [account]);
        for (room, first) in rooms {
            let msgs: Vec<(String, Value)> = c
                .prepare_cached(
                    "SELECT from_name, body FROM chat WHERE room = ?1 AND seq >= ?2 AND kind = 'msg' AND deleted = 0 AND from_account != ?3 ORDER BY seq",
                )
                .and_then(|mut st| {
                    st.query_map(params![room, first, account], |r| {
                        Ok((r.get(0)?, serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default()))
                    })?
                    .collect()
                })
                .unwrap_or_default();
            if !msgs.is_empty() {
                out.push((room, msgs));
            }
        }
    }
    let sql = "SELECT p.device, p.platform, p.token FROM push_tokens p JOIN devices d ON d.id = p.device AND d.disabled = 0
               WHERE d.account = ?1 AND COALESCE(json_extract(d.profile, '$.status'), '') != 'dnd'";
    for (room, msgs) in out {
        let (title, body) = digest(&msgs);
        // Not replaced by the next message, which would hide the rest.
        let note = Note { title, body, kind: "chat", tenancy: tn.id.clone(), tag: format!("held-{room}"), thread: format!("chat-{room}"), room };
        dispatch(tn, sql, &[account], note, &[]);
    }
}

/// Held for people who did not come back after this server was restarted.
pub fn release_all(tn: &Tenant) {
    let held: Vec<String> = tn
        .db()
        .prepare_cached("SELECT DISTINCT account FROM room_members WHERE held > 0")
        .and_then(|mut st| st.query_map([], |r| r.get(0))?.collect())
        .unwrap_or_default();
    for a in held.iter().filter(|a| !tn.hub.is_active(a)) {
        release(tn, a);
    }
}

/// A chat message: to members' phones that are not connected, unless they muted the room
/// or are using the app on another device.
pub fn chat(tn: &Tenant, from: &str, room: &str, seq: i64, sender: &str, body: &Value) {
    let busy: Vec<String> = {
        // Under the database lock: whoever stops using the app right now is released after this.
        let c = tn.db();
        let members: Vec<String> = c
            .prepare_cached("SELECT account FROM room_members WHERE room = ?1 AND account != ?2")
            .and_then(|mut st| st.query_map([room, from], |r| r.get(0))?.collect())
            .unwrap_or_default();
        let busy: Vec<String> = members.into_iter().filter(|a| tn.hub.is_active(a)).collect();
        for a in &busy {
            let _ = c.execute("UPDATE room_members SET held = ?1 WHERE room = ?2 AND account = ?3 AND held = 0", params![seq, room, a]);
        }
        busy
    };
    let sql = "SELECT p.device, p.platform, p.token FROM push_tokens p JOIN devices d ON d.id = p.device AND d.disabled = 0
               JOIN room_members m ON m.account = d.account AND m.room = ?1 AND m.muted = 0
               WHERE d.account != ?2 AND d.account NOT IN (SELECT value FROM json_each(?3))
               AND COALESCE(json_extract(d.profile, '$.status'), '') != 'dnd'";
    let note = Note {
        title: sender.to_string(),
        body: preview(body),
        kind: "chat",
        tenancy: tn.id.clone(),
        room: room.to_string(),
        tag: format!("chat-{room}"),
        thread: format!("chat-{room}"),
    };
    dispatch(tn, sql, &[room, from, &json!(busy).to_string()], note, &[]);
}

/// A note, for the devices it was stored for.
pub fn note(tn: &Tenant, sender: &str, devices: &[String]) {
    let sql = "SELECT p.device, p.platform, p.token FROM push_tokens p JOIN devices d ON d.id = p.device AND d.disabled = 0
               WHERE COALESCE(json_extract(d.profile, '$.status'), '') != 'dnd'";
    let n = Note {
        title: sender.to_string(),
        body: "쪽지를 보냈습니다".into(),
        kind: "note",
        tenancy: tn.id.clone(),
        room: String::new(),
        tag: "note".into(),
        thread: "note".into(),
    };
    if !devices.is_empty() {
        dispatch(tn, sql, &[], n, devices);
    }
}

/// `only`: just these devices (empty: every device the query finds).
fn dispatch(tn: &Tenant, sql: &str, args: &[&str], note: Note, only: &[String]) {
    let p = push();
    if p.fcm.is_none() && p.apns.is_none() {
        return;
    }
    let list: Vec<(String, String, String)> = tn
        .db()
        .prepare_cached(sql)
        .and_then(|mut st| st.query_map(rusqlite::params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .unwrap_or_default();
    let list: Vec<_> = list
        .into_iter()
        .filter(|(d, _, _)| (only.is_empty() || only.contains(d)) && !tn.hub.is_online(d))
        .collect();
    if list.is_empty() {
        return;
    }
    let path = tn.dir.join("relay.db");
    tokio::spawn(async move {
        for (device, platform, token) in list {
            let r = match (platform.as_str(), &p.fcm, &p.apns) {
                ("fcm", Some(f), _) => f.send(&token, &note).await,
                ("apns", _, Some(a)) => a.send(&token, &note).await,
                _ => continue,
            };
            match r {
                Ok(true) => {}
                Ok(false) => {
                    // The app was removed from the phone.
                    if let Ok(c) = rusqlite::Connection::open(&path) {
                        let _ = c.busy_timeout(Duration::from_secs(5));
                        let _ = c.execute("DELETE FROM push_tokens WHERE device = ?1 AND token = ?2", [&device, &token]);
                    }
                }
                Err(e) => eprintln!("push: {e}"),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::KeyPair;

    #[test]
    fn previews() {
        let none = "새 메시지를 보냈습니다";
        assert_eq!(preview(&json!({ "enc": "none", "text": " 안녕\n하세요 " })), "안녕\n하세요");
        assert_eq!(preview(&json!({ "text": "", "names": ["a.png", "b.txt"] })), "a.png, b.txt");
        assert_eq!(preview(&json!({ "enc": "none" })), none);
        assert_eq!(preview(&json!({ "enc": "room-xchacha20poly1305-v1", "data": "…", "text": "leak" })), none);
        let long = preview(&json!({ "text": "가".repeat(5000) }));
        assert_eq!(long.chars().count(), PREVIEW + 1);
    }

    #[test]
    fn what_was_held_is_one_notification() {
        let m = |who: &str, text: &str| (who.to_string(), json!({ "enc": "none", "text": text }));
        assert_eq!(digest(&[m("김", "하나")]), ("김".into(), "하나".into()));
        assert_eq!(digest(&[m("김", "하나"), m("김", "둘\n셋")]), ("김".into(), "하나\n둘 셋".into()));
        assert_eq!(digest(&[m("김", "하나"), m("이", "둘")]), ("김, 이".into(), "김: 하나\n이: 둘".into()));
        let many: Vec<_> = (0..40).map(|i| m(["김", "이", "박"][i % 3], &"가".repeat(500))).collect();
        let (title, body) = digest(&many);
        assert_eq!(title, "김, 이 외 1명");
        assert!(body.starts_with("이전 메시지 32개\n") && body.lines().count() == 9 && body.len() < 3000, "{}", body.len());
        let secret = ("김".to_string(), json!({ "enc": "x", "text": "leak" }));
        assert_eq!(digest(&[secret.clone(), secret]).1, "새 메시지 2개");
    }

    #[test]
    fn apns_token_is_signed_with_the_key() {
        let rng = ring::rand::SystemRandom::new();
        let doc = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let pem = format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", STANDARD.encode(doc.as_ref()));
        let a = Apns::new(&pem, "KID".into(), "TEAM".into(), "app".into(), false).unwrap();
        let t = a.token().unwrap();
        assert_eq!(t, a.token().unwrap(), "reused");
        let (text, sig) = t.rsplit_once('.').unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, a.key.public_key().as_ref())
            .verify(text.as_bytes(), &URL_SAFE_NO_PAD.decode(sig).unwrap())
            .unwrap();
    }
}
