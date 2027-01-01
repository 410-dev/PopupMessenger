//! What chat.rs needs from the mobile app.

use crate::chat::Msg;
use crate::relay::{self, Conn};
use crate::relay_io::Stream;
use crate::App;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_pm_native::NativeExt;

pub use crate::relay::human;
pub use crate::store::sanitize;

fn find(app: &AppHandle, conn: &str) -> Option<Arc<Conn>> {
    app.state::<App>().relay.get(conn)
}

fn no_conn() -> String {
    "릴레이 서버에 연결되어 있지 않습니다".into()
}

pub fn now() -> i64 {
    crate::store::now_ms() as i64
}

pub fn dir(app: &AppHandle) -> PathBuf {
    app.state::<App>().store.dir.clone()
}

pub fn device(app: &AppHandle) -> String {
    app.state::<App>().store.my_id()
}

/// (id, label) of every connection.
pub fn conns(app: &AppHandle) -> Vec<(String, String)> {
    app.state::<App>().relay.list().iter().map(|c| (c.id.clone(), c.cfg().label())).collect()
}

pub fn online(app: &AppHandle, conn: &str) -> bool {
    find(app, conn).is_some_and(|c| c.online())
}

pub fn policy(app: &AppHandle, conn: &str) -> Value {
    find(app, conn).map(|c| c.cfg.lock().unwrap().policy.clone()).unwrap_or_default()
}

/// The server has chat rooms and the tenancy allows them.
pub fn supported(app: &AppHandle, conn: &str) -> bool {
    find(app, conn).is_some_and(|c| c.has("chat")) && policy(app, conn)["chat"]["enabled"] != false
}

pub fn has(app: &AppHandle, conn: &str, feature: &str) -> bool {
    find(app, conn).is_some_and(|c| c.has(feature))
}

/// The user lets this device make previews of the links they send.
pub fn link_previews(app: &AppHandle) -> bool {
    app.state::<App>().store.settings.lock().unwrap().link_preview
}

/// Only computers update themselves.
pub fn busy() {}

pub fn secure(app: &AppHandle, conn: &str) -> bool {
    policy(app, conn)["encryption"] == "e2ee"
}

pub fn account(app: &AppHandle, conn: &str) -> String {
    find(app, conn).map(|c| c.cfg.lock().unwrap().account.clone()).unwrap_or_default()
}

pub async fn request(app: &AppHandle, conn: &str, v: Value) -> Result<Value, String> {
    relay::request_raw(app, &*find(app, conn).ok_or_else(no_conn)?, v).await
}

pub async fn transfer(app: &AppHandle, conn: &str) -> Result<Stream, String> {
    relay::transfer_conn(&*find(app, conn).ok_or_else(no_conn)?).await
}

pub async fn sync_contacts(app: &AppHandle, conn: &str) {
    if let Some(c) = find(app, conn) {
        relay::sync_contacts(app, &c).await;
    }
}

/// This device's (secret, public) key.
pub fn keypair(app: &AppHandle, conn: &str) -> Option<(String, String)> {
    let c = find(app, conn)?.cfg();
    app.state::<App>().relay.creds(&c.server_id, &c.tenancy).map(|k| (k.secret_key, k.public_key))
}

/// The first key seen of a device (ours included), if any.
pub fn pinned(app: &AppHandle, conn: &str, dev: &str) -> Option<String> {
    if dev == device(app) {
        return keypair(app, conn).map(|k| k.1);
    }
    find(app, conn)?.cfg.lock().unwrap().pins.get(dev).cloned()
}

/// A contact's device key, and whether it changed without the user having accepted it.
pub fn device_key(app: &AppHandle, conn: &str, account: &str, dev: &str) -> Option<(String, bool)> {
    let conn = find(app, conn)?;
    let c = conn.cfg.lock().unwrap();
    let d = c.contacts.get(account)?["devices"].as_array()?.iter().find(|d| d["id"] == dev)?.clone();
    let k = d["pubkey"].as_str().filter(|k| !k.is_empty())?.to_string();
    Some((k, c.key_changed.iter().any(|x| x == dev)))
}

/// (account, device) of every device of these accounts.
pub fn devices(app: &AppHandle, conn: &str, accounts: &[String]) -> Vec<(String, String)> {
    let Some(conn) = find(app, conn) else { return vec![] };
    let c = conn.cfg.lock().unwrap();
    accounts
        .iter()
        .filter_map(|a| Some((a, c.contacts.get(a)?["devices"].as_array()?)))
        .flat_map(|(a, ds)| ds.iter().filter_map(move |d| Some((a.clone(), d["id"].as_str()?.to_string()))))
        .collect()
}

pub struct Files {
    pub list: Vec<(PathBuf, String, u64)>,
    tokens: Vec<String>,
}

impl Files {
    /// Kept after a failure, so the message can be sent again.
    pub fn done(&self, app: &AppHandle, sent: bool) {
        if sent {
            for t in &self.tokens {
                crate::stage_drop(app.state(), t.clone());
            }
        }
    }
}

pub async fn gather(app: &AppHandle, _job: &str, files: &[String]) -> Result<Files, String> {
    let st = app.state::<App>();
    let g = st.store.staged.lock().unwrap();
    let mut list = Vec::new();
    for t in files {
        let s = g.get(t).ok_or("첨부파일을 다시 고르세요")?;
        list.push((s.path.clone(), s.name.clone(), s.size));
    }
    Ok(Files { list, tokens: files.to_vec() })
}

pub async fn use_file(app: &AppHandle, p: &Path, action: &str) -> Result<String, String> {
    let (app, path, action) = (app.clone(), p.to_string_lossy().into_owned(), action.to_string());
    tauri::async_runtime::spawn_blocking(move || {
        let n = app.native();
        match action.as_str() {
            "share" => n.share(&path).map(|_| String::new()),
            "save" => n.save(&path),
            _ => n.open(&path).map(|_| String::new()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Pictures to where the phone keeps them. Returns "" or where they are.
pub async fn save_files(app: &AppHandle, paths: &[PathBuf]) -> Result<String, String> {
    let (app, paths) = (app.clone(), paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>());
    tauri::async_runtime::spawn_blocking(move || app.native().save_all(&paths)).await.map_err(|e| e.to_string())?
}

/// Someone wrote: a banner in the app, unless the room is on screen.
pub fn incoming(app: &AppHandle, conn: &str, room: &str, title: &str, m: &Msg) {
    let st = app.state::<App>();
    let quiet = {
        let s = st.store.settings.lock().unwrap();
        !s.popup || s.status == "dnd"
    };
    let here = *st.viewing.lock().unwrap() == (conn.to_string(), room.to_string());
    if quiet || here || !st.relay.on_screen() {
        return;
    }
    app.native().haptic();
    let text = if m.locked {
        "암호화된 메시지".to_string()
    } else if m.text.is_empty() {
        m.files.iter().filter_map(|f| f["name"].as_str()).collect::<Vec<_>>().join(", ")
    } else {
        m.text.chars().take(200).collect()
    };
    let _ = app.emit("chat-incoming", json!({ "conn": conn, "room": room, "title": title, "from": m.from_name, "text": text }));
}

/// The page counts for itself.
pub fn unread_changed(_app: &AppHandle) {}
