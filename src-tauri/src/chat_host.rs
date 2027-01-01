//! What chat.rs needs from the desktop app.

use crate::chat::Msg;
use crate::relay::{self, Link};
use crate::relay_io::Stream;
use crate::state::AppState;
use crate::{net, tray};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

pub use crate::net::{human, sanitize};

fn link(app: &AppHandle, conn: &str) -> Option<Arc<Link>> {
    app.state::<AppState>().relay.link(conn)
}

fn no_link() -> String {
    "릴레이 서버에 연결되어 있지 않습니다".into()
}

pub fn now() -> i64 {
    crate::state::now_ms() as i64
}

pub fn dir(app: &AppHandle) -> PathBuf {
    app.state::<AppState>().dir.clone()
}

pub fn device(app: &AppHandle) -> String {
    app.state::<AppState>().my_id()
}

/// (id, label) of every connection.
pub fn conns(app: &AppHandle) -> Vec<(String, String)> {
    app.state::<AppState>().relay.links().iter().map(|l| (l.id(), l.cfg.lock().unwrap().label())).collect()
}

pub fn online(app: &AppHandle, conn: &str) -> bool {
    link(app, conn).is_some_and(|l| l.online())
}

pub fn policy(app: &AppHandle, conn: &str) -> Value {
    link(app, conn).map(|l| l.policy()).unwrap_or_default()
}

/// The server has chat rooms and the tenancy allows them.
pub fn supported(app: &AppHandle, conn: &str) -> bool {
    link(app, conn).is_some_and(|l| l.cfg.lock().unwrap().has("chat")) && policy(app, conn)["chat"]["enabled"] != false
}

pub fn has(app: &AppHandle, conn: &str, feature: &str) -> bool {
    link(app, conn).is_some_and(|l| l.cfg.lock().unwrap().has(feature))
}

/// The user lets this device make previews of the links they send.
pub fn link_previews(app: &AppHandle) -> bool {
    app.state::<AppState>().settings.lock().unwrap().link_preview
}

/// Held while something is on its way, so that an update does not cut it off.
pub fn busy() -> crate::updater::Busy {
    crate::updater::busy()
}

pub fn secure(app: &AppHandle, conn: &str) -> bool {
    policy(app, conn)["encryption"] == "e2ee"
}

pub fn account(app: &AppHandle, conn: &str) -> String {
    link(app, conn).map(|l| l.cfg.lock().unwrap().account.clone()).unwrap_or_default()
}

pub async fn request(app: &AppHandle, conn: &str, v: Value) -> Result<Value, String> {
    relay::request_raw(&*link(app, conn).ok_or_else(no_link)?, v).await
}

pub async fn transfer(app: &AppHandle, conn: &str) -> Result<Stream, String> {
    relay::transfer_conn(&*link(app, conn).ok_or_else(no_link)?).await
}

pub async fn sync_contacts(app: &AppHandle, conn: &str) {
    if let Some(l) = link(app, conn) {
        relay::sync_contacts(app, &l).await;
    }
}

/// This device's (secret, public) key.
pub fn keypair(app: &AppHandle, conn: &str) -> Option<(String, String)> {
    let c = link(app, conn)?.config();
    app.state::<AppState>().relay.creds(&c.server_id, &c.tenancy).map(|k| (k.secret_key, k.public_key))
}

/// The first key seen of a device (ours included), if any.
pub fn pinned(app: &AppHandle, conn: &str, dev: &str) -> Option<String> {
    if dev == device(app) {
        return keypair(app, conn).map(|k| k.1);
    }
    link(app, conn)?.cfg.lock().unwrap().pins.get(dev).cloned()
}

/// A contact's device key, and whether it changed without the user having accepted it.
pub fn device_key(app: &AppHandle, conn: &str, account: &str, dev: &str) -> Option<(String, bool)> {
    let l = link(app, conn)?;
    let c = l.cfg.lock().unwrap();
    let d = c.contacts.get(account)?["devices"].as_array()?.iter().find(|d| d["id"] == dev)?.clone();
    let k = d["pubkey"].as_str().filter(|k| !k.is_empty())?.to_string();
    Some((k, c.key_changed.iter().any(|x| x == dev)))
}

/// (account, device) of every device of these accounts.
pub fn devices(app: &AppHandle, conn: &str, accounts: &[String]) -> Vec<(String, String)> {
    let Some(l) = link(app, conn) else { return vec![] };
    let c = l.cfg.lock().unwrap();
    accounts
        .iter()
        .filter_map(|a| Some((a, c.contacts.get(a)?["devices"].as_array()?)))
        .flat_map(|(a, ds)| ds.iter().filter_map(move |d| Some((a.clone(), d["id"].as_str()?.to_string()))))
        .collect()
}

pub struct Files {
    pub list: Vec<(PathBuf, String, u64)>,
    tmp: PathBuf,
}

impl Files {
    pub fn done(&self, _app: &AppHandle, _sent: bool) {
        let _ = std::fs::remove_dir_all(&self.tmp);
    }
}

pub async fn gather(app: &AppHandle, job: &str, files: &[String]) -> Result<Files, String> {
    let g = net::gather(app, job, files).await?;
    Ok(Files { list: g.list.into_iter().map(|(p, n, s)| (p.into(), n, s)).collect(), tmp: g.tmp })
}

/// "open", "save" (a copy among the received files, shown in its folder).
pub async fn use_file(app: &AppHandle, p: &Path, action: &str) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    if action != "save" {
        app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())?;
        return Ok(p.to_string_lossy().into_owned());
    }
    let fin = save(app, p).await?;
    let _ = app.opener().reveal_item_in_dir(&fin);
    Ok(fin.to_string_lossy().into_owned())
}

/// Copies among the received files, and shows them in their folder. Returns the folder.
pub async fn save_files(app: &AppHandle, paths: &[PathBuf]) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let mut saved = Vec::new();
    for p in paths {
        saved.push(save(app, p).await?);
    }
    let _ = app.opener().reveal_items_in_dir(&saved);
    Ok(saved.first().and_then(|p| p.parent()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default())
}

async fn save(app: &AppHandle, p: &Path) -> Result<PathBuf, String> {
    let (_, _, dir, _) = app.state::<AppState>().limits();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (tmp, fin) = net::reserve_path(&dir, &name).ok_or("저장할 수 없습니다. 저장 위치를 확인하세요")?;
    if let Err(e) = tokio::fs::copy(p, &tmp).await {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    std::fs::rename(&tmp, &fin).map_err(|e| e.to_string())?;
    Ok(fin)
}

/// Someone wrote: a notification, unless the room is being looked at.
pub fn incoming(app: &AppHandle, conn: &str, room: &str, title: &str, m: &Msg) {
    let st = app.state::<AppState>();
    let quiet = {
        let s = st.settings.lock().unwrap();
        !s.notify || s.status == crate::state::Status::Dnd
    };
    if quiet || st.viewing.lock().unwrap().values().any(|v| v.0 == conn && v.1 == room) {
        return;
    }
    let files: Vec<&str> = m.files.iter().filter_map(|f| f["name"].as_str()).collect();
    let text = if m.locked { "암호화된 메시지" } else { &m.text };
    crate::notify::chat(app, conn, room, title, &m.from_name, text, &files);
}

pub fn unread_changed(app: &AppHandle) {
    static LAST: AtomicI64 = AtomicI64::new(-1);
    let n = crate::chat::unread(app) + crate::lan_chat::unread(app);
    if LAST.swap(n, Ordering::Relaxed) != n {
        tray::refresh(app);
        crate::notify::sweep(app);
    }
}
