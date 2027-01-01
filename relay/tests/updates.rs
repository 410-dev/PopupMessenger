//! New versions of the app: fetched from a stand-in for GitHub, offered as the server's
//! administrator wants. Alone in this file: where they come from is read from the environment.

use axum::routing::get;
use axum::Router;
use base64::Engine;
use popup_relay::settings::{Auth, Encryption, Registration};
use popup_relay::{frame, start, store, updates, Config, Running};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const T: Duration = Duration::from_secs(10);
const LIST: &str = include_str!("updates/updates.json");
const SIG: &str = include_str!("updates/updates.json.minisig");
const FILE: &[u8] = include_bytes!("updates/app-setup.exe");

async fn req(s: &mut TcpStream, mut v: Value) -> Value {
    v["rid"] = json!("r");
    frame::write(s, &v).await.unwrap();
    loop {
        let f = frame::read(s, T).await.unwrap().unwrap();
        if f["rid"] == "r" {
            return f;
        }
    }
}

async fn logon(r: &Running) -> (TcpStream, String) {
    let mut c = TcpStream::connect(r.relay_addr).await.unwrap();
    let h = req(&mut c, json!({ "t": "hello", "proto": 1 })).await;
    assert!(h["features"].as_array().unwrap().contains(&json!("updates")));
    let secret = base64::engine::general_purpose::STANDARD.encode("a-secret-of-this-device-0123456789");
    let l = req(&mut c, json!({ "t": "login", "id": "pc", "device_secret": secret, "profile": { "name": "pc", "status": "online" } })).await;
    (c, l["session"].as_str().unwrap().into())
}

/// A request to the admin server; returns (status, answer).
async fn admin(r: &Running, method: &str, path: &str, cookie: &str, body: &[u8]) -> (u16, Value, String) {
    let mut s = TcpStream::connect(r.admin_addr).await.unwrap();
    let head = format!("{method} {path} HTTP/1.1\r\nhost: x\r\nx-relay-admin: 1\r\ncontent-type: application/json\r\ncookie: {cookie}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).await.unwrap();
    // Refused, it may close before it has read everything.
    let _ = s.write_all(body).await;
    let mut b = Vec::new();
    let _ = s.read_to_end(&mut b).await;
    let t = String::from_utf8_lossy(&b).into_owned();
    let Some((h, b)) = t.split_once("\r\n\r\n") else { return (0, Value::Null, String::new()) };
    let cookie = h.lines().find_map(|l| l.strip_prefix("set-cookie: ")).and_then(|c| c.split(';').next()).unwrap_or("").to_string();
    (h.split(' ').nth(1).unwrap().parse().unwrap(), serde_json::from_str(b).unwrap_or(Value::Null), cookie)
}

#[tokio::test]
async fn apps_get_signed_updates() {
    let web = Router::new()
        .route("/rel/updates.json", get(|| async { LIST }))
        .route("/rel/updates.json.minisig", get(|| async { SIG }))
        .route("/rel/app-setup.exe", get(|| async { axum::response::Redirect::temporary("/elsewhere") }))
        .route("/elsewhere", get(|| async { FILE }));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, web).await });
    std::env::set_var("UPDATES_URL", format!("http://{at}/rel"));
    std::env::set_var("PM_UPDATE_KEY", include_str!("updates/key.pub"));

    let dir = std::env::temp_dir().join(format!("popup-updates-test-{}", store::new_id()));
    let any = "127.0.0.1:0".parse().unwrap();
    let cfg = || Config { data_dir: dir.clone(), relay_bind: any, admin_bind: any, tls_cert: None, tls_key: None, tls_names: vec!["localhost".into()] };
    let r = start(cfg()).await.unwrap();
    let mut s = r.server.settings();
    s.policy.auth = Auth::None;
    s.policy.registration = Registration::Open;
    s.policy.encryption = Encryption::Plain;
    r.server.set_settings(s);

    let (mut c, session) = logon(&r).await;
    assert!(req(&mut c, json!({ "t": "update" })).await["manifest"].is_null());
    // By default an administrator has to agree.
    assert_eq!(updates::fetch(&r.server).await, Ok(true));
    assert_eq!(updates::fetch(&r.server).await, Ok(false), "the same again");
    assert!(req(&mut c, json!({ "t": "update" })).await["manifest"].is_null(), "waits");
    updates::approve(&r.server).unwrap();
    let u = req(&mut c, json!({ "t": "update" })).await;
    assert_eq!((u["manifest"].as_str(), u["sig"].as_str()), (Some(LIST), Some(SIG)), "as it was signed");

    let mut t = TcpStream::connect(r.relay_addr).await.unwrap();
    req(&mut t, json!({ "t": "hello", "proto": 1 })).await;
    assert_eq!(req(&mut t, json!({ "t": "auth", "session": session })).await["t"], "ok");
    for from in [0usize, 5] {
        let h = req(&mut t, json!({ "t": "update_fetch", "version": "9.9.9", "file": "windows-x64", "from": from })).await;
        assert_eq!(h["size"], FILE.len() - from, "{h}");
        let mut b = vec![0; FILE.len() - from];
        t.read_exact(&mut b).await.unwrap();
        assert_eq!(b, &FILE[from..]);
    }
    for bad in [json!({ "version": "9.9.9", "file": "../state.json" }), json!({ "version": "1.0.0", "file": "windows-x64" })] {
        let mut q = bad;
        q["t"] = json!("update_fetch");
        assert_eq!(req(&mut t, q).await["code"], "not_found");
    }

    // Taken back, it stays that way even where new versions go out by themselves.
    updates::withdraw(&r.server).unwrap();
    assert!(req(&mut c, json!({ "t": "update" })).await["manifest"].is_null());
    let mut ss = r.server.server_settings();
    ss.updates = "auto".into();
    r.server.set_server_settings(ss);
    assert_eq!(updates::fetch(&r.server).await, Ok(false));
    assert!(req(&mut c, json!({ "t": "update" })).await["manifest"].is_null());

    // By hand, over the admin page: only complete and unchanged.
    let (st, v, cookie) = admin(&r, "POST", "/api/setup", "", br#"{"username":"root","password":"a-long-password-1"}"#).await;
    assert_eq!(st, 200, "{v}");
    assert_ne!(admin(&r, "GET", "/api/updates", "", b"").await.0, 200, "not for everyone");
    let put = |n: &'static str, b: &'static [u8]| { let (r, cookie) = (&r, cookie.clone()); async move { admin(r, "PUT", &format!("/api/updates/files/{n}"), &cookie, b).await.0 } };
    assert_eq!(put("updates.json", LIST.as_bytes()).await, 200);
    assert_eq!(put("updates.json.minisig", SIG.as_bytes()).await, 200);
    assert_eq!(admin(&r, "POST", "/api/updates/import", &cookie, b"").await.0, 400, "a file is missing");
    assert_eq!(put("app-setup.exe", b"something else").await, 200);
    assert_eq!(admin(&r, "POST", "/api/updates/import", &cookie, b"").await.0, 400, "another file");
    assert_ne!(put("..%2Fx", b"x").await, 200);
    assert_eq!(put("app-setup.exe", FILE).await, 200);
    let (st, v, _) = admin(&r, "POST", "/api/updates/import", &cookie, b"").await;
    assert_eq!((st, v["live"]["version"].as_str()), (200, Some("9.9.9")), "{v}");
    assert_eq!(req(&mut c, json!({ "t": "update" })).await["manifest"], LIST);
    // Still there after a restart.
    let r2 = start(cfg()).await.unwrap();
    assert_eq!(updates::info(&r2.server)["live"]["version"], "9.9.9");
}
