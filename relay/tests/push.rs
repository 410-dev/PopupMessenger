//! Push notifications against a stand-in for Google's servers. Alone in this file: the
//! credentials are read from the environment once per process.

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use popup_relay::settings::{Auth, Encryption, Registration};
use popup_relay::{frame, start, store, Config, Running};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;

type Log = Arc<Mutex<Vec<Value>>>;

async fn google(log: Log) -> std::net::SocketAddr {
    let app = Router::new()
        .route("/token", post(|| async { Json(json!({ "access_token": "at", "expires_in": 3600 })) }))
        .route(
            "/v1/projects/proj/messages:send",
            post(|State(log): State<Log>, h: axum::http::HeaderMap, Json(v): Json<Value>| async move {
                assert_eq!(h["authorization"], "Bearer at");
                let gone = v["message"]["token"] == "gone";
                log.lock().unwrap().push(v);
                if gone {
                    return (StatusCode::NOT_FOUND, Json(json!({ "error": { "details": [{ "errorCode": "UNREGISTERED" }] } })));
                }
                (StatusCode::OK, Json(json!({})))
            }),
        )
        .with_state(log);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await });
    addr
}

struct Client(TcpStream);

impl Client {
    async fn req(&mut self, mut v: Value) -> Value {
        v["rid"] = json!("r");
        frame::write(&mut self.0, &v).await.unwrap();
        loop {
            let f = frame::read(&mut self.0, Duration::from_secs(10)).await.unwrap().unwrap();
            if f["rid"] == "r" {
                return f;
            }
        }
    }
}

async fn logon(r: &Running, dev: &str) -> (Client, Value, Value) {
    let mut c = Client(TcpStream::connect(r.relay_addr).await.unwrap());
    let h = c.req(json!({ "t": "hello", "proto": 1 })).await;
    let secret = base64::engine::general_purpose::STANDARD.encode(format!("secret-of-{dev}-0123456789"));
    let l = c.req(json!({ "t": "login", "id": dev, "device_secret": secret, "profile": { "name": dev, "status": "online" } })).await;
    (c, h, l)
}

#[tokio::test]
async fn closed_phones_are_told_through_fcm() {
    let log: Log = Default::default();
    let google = google(log.clone()).await;
    let dir = std::env::temp_dir().join(format!("popup-push-test-{}", store::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pem = std::process::Command::new("openssl").args(["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"]).output().unwrap();
    let key = json!({ "project_id": "proj", "client_email": "a@b", "token_uri": format!("http://{google}/token"),
                      "private_key": String::from_utf8(pem.stdout).unwrap() });
    std::fs::write(dir.join("fcm.json"), key.to_string()).unwrap();
    std::env::set_var("PUSH_FCM_KEY", dir.join("fcm.json"));
    std::env::set_var("PUSH_FCM_API", format!("http://{google}"));

    let any = "127.0.0.1:0".parse().unwrap();
    let r = start(Config { data_dir: dir, relay_bind: any, admin_bind: any, tls_cert: None, tls_key: None, tls_names: vec!["localhost".into()] }).await.unwrap();
    let mut s = r.server.settings();
    s.policy.auth = Auth::None;
    s.policy.registration = Registration::Open;
    s.policy.encryption = Encryption::Plain;
    r.server.set_settings(s);

    let (mut p, h, l) = logon(&r, "phone").await;
    assert_eq!(h["push"], json!(["fcm"]));
    assert_eq!(p.req(json!({ "t": "push_token", "platform": "fcm", "token": "tok" })).await["t"], "ok");
    let (mut a, _, _) = logon(&r, "desk").await;
    let room = a.req(json!({ "t": "room_create", "kind": "direct", "members": [l["account"]] })).await["room"]["id"].clone();
    let say = |id: &str| json!({ "t": "chat_send", "room": room, "id": id, "files": [], "body": { "enc": "none", "text": "secret words" } });
    let settle = || tokio::time::sleep(Duration::from_millis(500));

    a.req(say("push0001")).await;
    settle().await;
    assert!(log.lock().unwrap().is_empty(), "the app is open");
    p.req(json!({ "t": "logout" })).await;
    settle().await;
    a.req(say("push0002")).await;
    settle().await;
    {
        let l = log.lock().unwrap();
        assert_eq!(l.len(), 1);
        let m = &l[0]["message"];
        assert_eq!((m["token"].clone(), m["notification"]["title"].clone(), m["data"]["room"].clone()), (json!("tok"), json!("desk"), room.clone()));
        assert_eq!(m["notification"]["body"], "secret words");
    }
    // While a computer of theirs is in use the phone is quiet; then it gets what is unread.
    let n = || log.lock().unwrap().len();
    let (mut p, _, _) = logon(&r, "phone").await;
    let code = r.server.unmigrated().db().query_row("SELECT account FROM devices WHERE id = 'phone'", [], |x| x.get::<_, String>(0)).unwrap();
    p.req(json!({ "t": "logout" })).await;
    let (mut pc, _, _) = logon(&r, "second").await;
    r.server.unmigrated().db().execute("UPDATE devices SET account = ?1 WHERE id = 'second'", [&code]).unwrap();
    pc.req(json!({ "t": "logout" })).await;
    let (mut pc, _, l2) = logon(&r, "second").await;
    assert_eq!(l2["account"], json!(code));
    assert_eq!(pc.req(json!({ "t": "active", "on": true })).await["t"], "ok");
    let before = n();
    a.req(say("held0001")).await;
    let read = a.req(say("held0002")).await["msg"]["seq"].clone();
    settle().await;
    assert_eq!(n(), before, "in use on a computer");
    pc.req(json!({ "t": "chat_read", "room": room, "seq": read })).await;
    pc.req(json!({ "t": "active", "on": false })).await;
    settle().await;
    assert_eq!(n(), before, "all of it was read");
    pc.req(json!({ "t": "active", "on": true })).await;
    a.req(say("held0003")).await;
    a.req(say("held0004")).await;
    pc.req(json!({ "t": "active", "on": false })).await;
    settle().await;
    assert_eq!(n(), before + 1, "one for the room");
    assert_eq!(log.lock().unwrap()[before]["message"]["notification"]["body"], "secret words\nsecret words");
    a.req(say("held0005")).await;
    settle().await;
    assert_eq!(n(), before + 2, "away: as they come");
    pc.req(json!({ "t": "active", "on": true })).await;
    a.req(say("held0006")).await;
    settle().await;
    assert_eq!(n(), before + 2, "back again");
    // Gone without a word: after a while it counts as away.
    drop(pc);
    tokio::time::sleep(Duration::from_secs(14)).await;
    assert_eq!(n(), before + 2, "may come back");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(n(), before + 3);
    log.lock().unwrap().truncate(1);

    // Muted rooms stay quiet; a token Google no longer knows is forgotten.
    let (mut p, _, _) = logon(&r, "phone").await;
    p.req(json!({ "t": "room_mute", "room": room, "on": true })).await;
    p.req(json!({ "t": "logout" })).await;
    settle().await;
    a.req(say("push0003")).await;
    settle().await;
    assert_eq!(log.lock().unwrap().len(), 1);
    let (mut p, _, _) = logon(&r, "phone").await;
    p.req(json!({ "t": "room_mute", "room": room, "on": false })).await;
    p.req(json!({ "t": "push_token", "platform": "fcm", "token": "gone" })).await;
    p.req(json!({ "t": "logout" })).await;
    settle().await;
    a.req(say("push0004")).await;
    settle().await;
    let n: i64 = r.server.unmigrated().db().query_row("SELECT COUNT(*) FROM push_tokens", [], |x| x.get(0)).unwrap();
    assert_eq!((log.lock().unwrap().len(), n), (2, 0));
}
