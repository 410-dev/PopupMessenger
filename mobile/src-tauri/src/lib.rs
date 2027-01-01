//! PopupMessenger for Android and iOS. Unlike the desktop app there is no LAN:
//! the phone belongs to one or more relay connections (a server and a tenancy each)
//! and talks to everyone through them, and it cannot be used until it has joined
//! one (see relay.rs for when they are connected).

#[path = "../../../src-tauri/src/chat.rs"]
mod chat;
mod chat_host;
#[path = "../../../src-tauri/src/e2ee.rs"]
mod e2ee;
#[path = "../../../src-tauri/src/history.rs"]
mod history;
#[path = "../../../src-tauri/src/preview.rs"]
mod preview;
mod relay;
#[path = "../../../src-tauri/src/relay_io.rs"]
#[allow(dead_code)] // its hello and probe: the phone names a tenancy (relay.rs)
mod relay_io;
mod store;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use store::*;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_pm_native::NativeExt;

pub struct App {
    pub store: Store,
    pub relay: relay::Relay,
    /// The chat room on screen (connection, room): no notifications for it.
    pub viewing: Mutex<(String, String)>,
}

type R<T> = Result<T, String>;

/// Everything the first screen needs.
#[tauri::command]
fn boot(app: AppHandle, st: State<App>) -> Value {
    json!({
        "settings": *st.store.settings.lock().unwrap(),
        "relay": relay::info(&app),
        "unread": st.store.unread(),
        "version": app.package_info().version.to_string(),
        "platform": relay::HOST,
    })
}

#[tauri::command]
fn foreground(app: AppHandle, on: bool) {
    relay::set_foreground(&app, on);
}

#[tauri::command]
async fn insets(app: AppHandle) {
    app.native().insets();
}

/// The colors of the system bars: `mode` "system", "light" or "dark", and what it comes to.
#[tauri::command]
async fn appearance(app: AppHandle, mode: String, dark: bool) {
    app.native().appearance(&mode, dark);
}

/// A swiped message is far enough to be answered.
#[tauri::command]
async fn haptic(app: AppHandle) {
    app.native().haptic();
}

// ---------------------------------------------------------------- joining

#[tauri::command]
async fn probe(app: AppHandle, url: String, tenancy: String) -> R<Value> {
    relay::probe(&app, &url, &tenancy).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn join(app: AppHandle, url: String, tls: bool, fingerprint: String, tenancy: String, mode: String, user: String, pass: String, name: String) -> R<Value> {
    let st = app.state::<App>();
    let name = name.trim();
    if name.is_empty() {
        return Err("이름을 입력하세요".into());
    }
    st.store.settings.lock().unwrap().name = name.chars().take(40).collect();
    st.store.save_settings();
    let r = relay::join(&app, &url, tls, &fingerprint, &tenancy, &mode, &user, &pass).await;
    relay::announce(&app); // the name may have changed for the other connections
    r
}

/// Starts signing in through the browser, which this opens (relay_io::app_login).
#[tauri::command]
async fn sso(app: AppHandle, url: String, tls: bool, fingerprint: String, tenancy: String) -> R<Value> {
    let name = app.state::<App>().store.settings.lock().unwrap().name.clone();
    let name = if name.is_empty() { relay::HOST.to_string() } else { format!("{name} ({})", relay::HOST) };
    let r = relay_io::app_login(&url, tls, &fingerprint, &tenancy, &name, None).await?;
    app.native().open_url(r["url"].as_str().unwrap_or(""))?;
    Ok(r)
}

/// Waits a while for the browser: {user, pass} for `join`, or {pending}.
#[tauri::command]
async fn sso_wait(url: String, tls: bool, fingerprint: String, tenancy: String, poll: String) -> R<Value> {
    relay_io::app_login(&url, tls, &fingerprint, &tenancy, "", Some(&poll)).await
}

/// Opens a link from a message in the browser. Message text is untrusted, so only plain
/// http(s) URLs with a host and no embedded credentials pass.
#[tauri::command]
async fn open_url(app: AppHandle, url: String) -> R<()> {
    let u = tauri::Url::parse(&url).map_err(|_| "올바른 주소가 아닙니다".to_string())?;
    let safe = url.len() <= 2048 && matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty()) && u.username().is_empty() && u.password().is_none();
    if !safe {
        return Err("열 수 없는 주소입니다".into());
    }
    app.native().open_url(u.as_str())
}

/// Removes one relay connection.
#[tauri::command]
async fn unlink(app: AppHandle, conn: String) {
    relay::unlink(&app, &conn).await;
}

#[tauri::command]
fn relay_info(app: AppHandle) -> Value {
    relay::info(&app)
}

/// Reconnects one connection, or all of them without `conn`.
#[tauri::command]
fn reconnect(app: AppHandle, conn: Option<String>) {
    relay::reconnect(&app, conn.as_deref().unwrap_or(""));
}

#[tauri::command]
fn refresh(app: AppHandle) {
    relay::refresh(&app);
}

#[tauri::command]
async fn hold(app: AppHandle, conn: String, mode: Option<String>) -> R<String> {
    relay::hold(&app, &conn, mode.as_deref()).await
}

#[tauri::command]
fn accept_keys(app: AppHandle) {
    relay::accept_keys(&app);
}

// ---------------------------------------------------------------- people

#[tauri::command]
fn contacts(app: AppHandle) -> Vec<Value> {
    relay::contacts(&app)
}

#[tauri::command]
async fn lookup(app: AppHandle, query: String) -> R<Value> {
    if query.trim().is_empty() {
        return Err("사용자 이름을 입력하세요".into());
    }
    relay::lookup(&app, &query).await
}

/// Checks an address typed as a recipient: who it reaches, through which connection.
#[tauri::command]
async fn resolve(app: AppHandle, address: String) -> R<Value> {
    relay::resolve(&app, &address).await
}

#[tauri::command]
fn departments(app: AppHandle) -> Vec<Value> {
    relay::departments(&app)
}

/// Everyone in a department, as recipients.
#[tauri::command]
async fn dept_members(app: AppHandle, conn: String, id: String) -> R<Vec<Value>> {
    relay::dept_members(&app, &conn, &id).await
}

/// Where a reply goes: the sender's account (all of their devices), or for "reply
/// all" every other account in the group too. Senders of other tenancies are not in
/// the contacts and are answered at their address.
#[tauri::command]
fn reply_targets(app: AppHandle, st: State<App>, id: String, all: bool) -> R<Vec<Value>> {
    let m = st.store.data.lock().unwrap().inbox.iter().find(|m| m.id == id).cloned().ok_or("쪽지가 없습니다")?;
    let me = st.store.my_id();
    let (conn, my_acc, my_addr) = relay::me_on(&app, &m.conn).ok_or("이 쪽지를 받은 릴레이 연결이 없습니다")?;
    let mut out: Vec<(String, String)> = Vec::new();
    if !m.from_address.is_empty() && relay::is_external(&app, &conn, &m.from_address) {
        out.push((m.from_address.clone(), m.from_name.clone()));
    } else {
        let sender = if !m.from.is_empty() { Some(m.from.clone()) } else { relay::account_of_device(&app, &conn, &m.from_device) };
        match sender {
            // A message from another of my devices: back to that device.
            Some(a) if a == my_acc && !m.from_device.is_empty() => out.push((format!("{a}/{}", m.from_device), String::new())),
            Some(a) if !a.is_empty() => out.push((a, String::new())),
            _ => {}
        }
    }
    if all {
        for mem in m.group.iter().flat_map(|g| g.members.iter()) {
            if mem.id == me {
                continue;
            }
            let to = if mem.id.contains('@') {
                // Mine is "<user>:<device>@…"; the group may name me without the device.
                let mine = !my_addr.is_empty()
                    && (mem.id == my_addr || my_addr.split_once('@').is_some_and(|(l, r)| mem.id == format!("{}@{r}", l.split(':').next().unwrap_or(l))));
                (!mine).then(|| mem.id.clone())
            } else {
                match mem.id.strip_prefix("r:") {
                    Some(a) => Some(a.to_string()),
                    None => relay::account_of_device(&app, &conn, &mem.id),
                }
                .filter(|a| !a.is_empty() && *a != my_acc)
            };
            if let Some(t) = to {
                if !out.iter().any(|o| o.0 == t) {
                    out.push((t, mem.name.clone()));
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|(t, n)| {
            let known = relay::target_name(&app, &conn, &t);
            let name = if known == t && !n.is_empty() { n } else { known };
            json!({ "conn": conn, "to": t, "name": name })
        })
        .collect())
}

// ---------------------------------------------------------------- messages

#[tauri::command]
fn messages(st: State<App>) -> Value {
    let d = st.store.data.lock().unwrap();
    json!({ "inbox": d.inbox, "sent": d.sent, "groups": d.groups })
}

#[tauri::command]
fn mark_read(app: AppHandle, st: State<App>, id: String) {
    let mut hit = false;
    if let Some(m) = st.store.data.lock().unwrap().inbox.iter_mut().find(|m| m.id == id && !m.read) {
        m.read = true;
        hit = true;
    }
    if hit {
        st.store.save_data();
        let _ = app.emit("messages", ());
    }
}

#[tauri::command]
fn mark_all_read(app: AppHandle, st: State<App>) {
    for m in st.store.data.lock().unwrap().inbox.iter_mut() {
        m.read = true;
    }
    st.store.save_data();
    let _ = app.emit("messages", ());
}

/// `kind`: "inbox" (also deletes its saved attachments) or "sent".
#[tauri::command]
fn delete_message(app: AppHandle, st: State<App>, kind: String, id: String) {
    let removed = {
        let mut d = st.store.data.lock().unwrap();
        if kind == "sent" {
            d.sent.retain(|s| s.id != id);
            None
        } else {
            let i = d.inbox.iter().position(|m| m.id == id);
            i.map(|i| d.inbox.remove(i))
        }
    };
    if let Some(m) = removed {
        remove_files(&m.files);
    }
    st.store.save_data();
    let _ = app.emit("messages", ());
}

/// Creates (empty id) or replaces a group.
#[tauri::command]
fn save_group(app: AppHandle, st: State<App>, mut g: Group) -> R<()> {
    g.name = g.name.trim().chars().take(80).collect();
    if g.name.is_empty() {
        return Err("그룹 이름을 입력하세요".into());
    }
    if g.members.is_empty() {
        return Err("그룹에 넣을 사람을 고르세요".into());
    }
    {
        let mut d = st.store.data.lock().unwrap();
        match d.groups.iter_mut().find(|x| !g.id.is_empty() && x.id == g.id) {
            Some(x) => *x = g,
            None => {
                g.id = new_id();
                d.groups.push(g);
            }
        }
    }
    st.store.save_data();
    let _ = app.emit("messages", ());
    Ok(())
}

#[tauri::command]
fn delete_group(app: AppHandle, st: State<App>, id: String) {
    st.store.data.lock().unwrap().groups.retain(|g| g.id != id);
    st.store.save_data();
    let _ = app.emit("messages", ());
}

/// As on computers; a phone only needs to know after how long the user counts as away.
#[tauri::command]
fn used() -> u64 {
    180_000
}

#[tauri::command]
fn chat_viewing(st: State<App>, conn: String, room: String) {
    *st.viewing.lock().unwrap() = (conn, room);
}

// ---------------------------------------------------------------- attachments

/// What another app shared to this one, staged like picked files, and the notification
/// that was tapped: {files: [{token, name, size}], text, open: {kind, tenancy, room}}.
#[tauri::command]
async fn take_launch(app: AppHandle) -> R<Value> {
    let a = app.clone();
    let mut v = tauri::async_runtime::spawn_blocking(move || a.native().take_launch()).await.map_err(|e| e.to_string())??;
    let st = app.state::<App>();
    // Copies the native side made for us, never someone's own files.
    let files: Vec<Value> = v["files"].as_array().into_iter().flatten().filter_map(|p| stage_path(&st, Path::new(p.as_str()?))).collect();
    v["files"] = json!(files);
    Ok(v)
}

/// Moves a file that was copied in for us among the staged attachments.
fn stage_path(st: &App, path: &Path) -> Option<Value> {
    let token = new_id();
    let dir = st.store.stage.join(&token);
    std::fs::create_dir_all(&dir).ok()?;
    let name = sanitize(&path.file_name()?.to_string_lossy());
    let to = dir.join(&name);
    if std::fs::rename(path, &to).is_err() {
        std::fs::copy(path, &to).ok()?;
        let _ = std::fs::remove_file(path);
    }
    let size = std::fs::metadata(&to).ok()?.len();
    st.store.staged.lock().unwrap().insert(token.clone(), Staged { name: name.clone(), path: to, size });
    Some(json!({ "token": token, "name": name, "size": size }))
}

/// Starts copying a picked file in from the webview (which only has it as a Blob).
#[tauri::command]
fn stage_open(st: State<App>, name: String) -> R<String> {
    let token = new_id();
    let dir = st.store.stage.join(&token);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let name = sanitize(&name);
    let path = dir.join(&name);
    std::fs::File::create(&path).map_err(|e| e.to_string())?;
    st.store.staged.lock().unwrap().insert(token.clone(), Staged { name, path, size: 0 });
    Ok(token)
}

/// Appends a base64 piece (the IPC on Android has no binary bodies).
#[tauri::command]
async fn stage_write(st: State<'_, App>, token: String, data: String) -> R<u64> {
    let bytes = B64.decode(data).map_err(|_| "잘못된 데이터".to_string())?;
    let mut g = st.store.staged.lock().unwrap();
    let s = g.get_mut(&token).ok_or("첨부파일이 없습니다")?;
    let mut f = std::fs::OpenOptions::new().append(true).open(&s.path).map_err(|e| e.to_string())?;
    f.write_all(&bytes).map_err(|e| if e.raw_os_error() == Some(28) { "저장 공간이 부족합니다".into() } else { e.to_string() })?;
    s.size += bytes.len() as u64;
    Ok(s.size)
}

#[tauri::command]
fn stage_drop(st: State<App>, token: String) {
    if let Some(s) = st.store.staged.lock().unwrap().remove(&token) {
        if let Some(dir) = s.path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// A small picture of a staged attachment.
#[tauri::command]
async fn file_thumb(app: AppHandle, r#ref: String) -> R<String> {
    let path = app.state::<App>().store.staged.lock().unwrap().get(&r#ref).map(|s| s.path.clone()).ok_or("첨부파일이 없습니다")?;
    chat::picture(&path, chat::Size::Thumb).await
}

/// Opens, shares or saves a received attachment.
#[tauri::command]
async fn file_action(app: AppHandle, path: String, action: String) -> R<String> {
    let st = app.state::<App>();
    // Only files this app saved.
    let p = PathBuf::from(&path);
    if !p.starts_with(&st.store.files) {
        return Err("열 수 없는 파일입니다".into());
    }
    let n = app.native();
    match action.as_str() {
        "share" => n.share(&path).map(|_| String::new()),
        "save" => n.save(&path),
        _ => n.open(&path).map(|_| String::new()),
    }
}

// ---------------------------------------------------------------- sending

#[derive(Deserialize)]
struct Outgoing {
    job: String,
    to: Vec<Dest>,
    text: String,
    /// Staged attachment tokens.
    files: Vec<String>,
    /// Show every recipient the others (their app offers "reply all").
    reveal: bool,
}

#[tauri::command]
async fn send(app: AppHandle, msg: Outgoing) -> R<Value> {
    let st = app.state::<App>();
    if msg.to.is_empty() {
        return Err("받는 사람을 고르세요".into());
    }
    if msg.text.trim().is_empty() && msg.files.is_empty() {
        return Err("내용을 입력하세요".into());
    }
    let staged: Vec<(PathBuf, String, u64)> = {
        let g = st.store.staged.lock().unwrap();
        let mut v = Vec::new();
        for t in &msg.files {
            let s = g.get(t).ok_or("첨부파일을 다시 고르세요")?;
            v.push((s.path.clone(), s.name.clone(), s.size));
        }
        v
    };
    // (connection, target, name); old saved recipients name no connection: the first.
    let dests: Vec<(String, String, String)> = msg
        .to
        .iter()
        .map(|d| {
            let conn = relay::me_on(&app, &d.conn).map(|m| m.0).unwrap_or_else(|| d.conn.clone());
            let name = if d.name.is_empty() { relay::target_name(&app, &conn, &d.to) } else { d.name.clone() };
            (conn, d.to.clone(), name)
        })
        .collect();
    let mut conns: Vec<String> = Vec::new();
    for (c, _, _) in &dests {
        if !conns.contains(c) {
            conns.push(c.clone());
        }
    }
    // One send per connection; each uploads the attachments once.
    let mut res: Vec<(String, String, relay::Outcome)> = Vec::new();
    for conn in &conns {
        let targets: Vec<String> = dests.iter().filter(|d| &d.0 == conn).map(|d| d.1.clone()).collect();
        // Recipients on this connection see the others as its ids name them.
        let group = (msg.reveal && dests.len() > 1).then(|| GroupInfo {
            name: String::new(),
            members: dests.iter().map(|(c, t, n)| Member { id: relay::member_id(&app, c, t, conn), name: n.clone() }).collect(),
        });
        for (t, r) in relay::send(&app, conn, &msg.job, &targets, &msg.text, &staged, group.as_ref()).await {
            res.push((conn.clone(), t, r));
        }
    }
    // Kept after a failure so the same sheet can try again; dropped when it closes.
    if res.iter().all(|r| r.2.is_ok()) {
        for t in &msg.files {
            stage_drop(st.clone(), t.clone());
        }
    }
    let to: Vec<Recipient> = dests
        .iter()
        .map(|(c, t, n)| {
            let r = res.iter().find(|r| &r.0 == c && &r.1 == t).map(|r| r.2.clone()).unwrap_or_else(|| Err("보내지 못했습니다".into()));
            let (via, error) = match r {
                Ok((via, note)) => (via, note),
                Err(e) => (String::new(), e),
            };
            Recipient { conn: c.clone(), to: t.clone(), name: n.clone(), ok: !via.is_empty(), via, error }
        })
        .collect();
    let any_ok = to.iter().any(|r| r.ok);
    let sent = Sent {
        id: new_id(),
        to: to.clone(),
        text: msg.text.clone(),
        files: staged.iter().map(|(_, n, s)| FileEntry { name: n.clone(), size: *s, path: String::new() }).collect(),
        ts: now_ms(),
    };
    if any_ok {
        st.store.push_sent(sent);
        let _ = app.emit("messages", ());
    }
    Ok(json!({ "ok": any_ok, "to": to }))
}

// ---------------------------------------------------------------- settings

#[derive(Deserialize)]
struct SettingsIn {
    name: String,
    status: String,
    popup: bool,
    max_files: u32,
    max_file_mb: u64,
    signature: String,
    tap: String,
    start_tab: String,
    link_preview: bool,
}

#[tauri::command]
fn set_settings(app: AppHandle, st: State<App>, s: SettingsIn) -> R<Value> {
    let name = s.name.trim();
    if name.is_empty() {
        return Err("이름을 입력하세요".into());
    }
    {
        let mut cur = st.store.settings.lock().unwrap();
        cur.name = name.chars().take(40).collect();
        cur.status = match s.status.as_str() {
            "dnd" | "offline" => s.status.clone(),
            _ => "online".into(),
        };
        cur.popup = s.popup;
        cur.max_files = s.max_files.min(1000);
        cur.max_file_mb = s.max_file_mb.clamp(1, 100 * 1024);
        cur.tap = if s.tap == "chat" { "chat".into() } else { "note".into() };
        cur.start_tab = if ["people", "chat", "notes", "groups"].contains(&s.start_tab.as_str()) { s.start_tab } else { "people".into() };
        cur.link_preview = s.link_preview;
        cur.signature = s.signature.chars().take(500).collect();
    }
    st.store.save_settings();
    relay::announce(&app);
    Ok(json!(*st.store.settings.lock().unwrap()))
}

/// Desktop builds exist to try the app with `tauri dev`. `POPUPMESSENGER_PROFILE=<name>`
/// runs another instance with its own data (two people on one PC), and on Windows
/// `POPUPMESSENGER_CDP_PORT` opens WebView2's remote debugging port so tests can drive it.
#[cfg(desktop)]
fn profile() -> Option<String> {
    std::env::var("POPUPMESSENGER_PROFILE")
        .ok()
        .filter(|p| !p.is_empty() && p.len() <= 32 && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

#[cfg(desktop)]
fn desktop_window<'a>(
    w: tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::App>,
    dir: &std::path::Path,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::App> {
    let w = w.title("PopupMessenger").inner_size(400.0, 800.0);
    if profile().is_none() {
        return w;
    }
    let w = w.title(format!("PopupMessenger ({})", profile().unwrap_or_default())).data_directory(dir.join("webview"));
    #[cfg(windows)]
    if let Some(p) = std::env::var("POPUPMESSENGER_CDP_PORT").ok().and_then(|p| p.parse::<u16>().ok()) {
        return w.additional_browser_args(&format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={p}"));
    }
    w
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_pm_native::init())
        .setup(|app| {
            let path = app.path();
            let dir = path.app_data_dir()?;
            #[cfg(desktop)]
            let dir = match profile() {
                Some(p) => dir.with_file_name(format!("{}.profile-{p}", dir.file_name().unwrap_or_default().to_string_lossy())),
                None => dir,
            };
            // Received files go where the user can reach them: the Files app on iOS
            // (Documents), the app's own folder in shared storage on Android.
            #[cfg(mobile)]
            let files = path.document_dir().map(|d| d.join("PopupMessenger")).unwrap_or_else(|_| dir.join("received"));
            #[cfg(not(mobile))]
            let files = dir.join("received");
            #[cfg(mobile)]
            let stage = path.app_cache_dir().unwrap_or_else(|_| dir.join("cache")).join("stage");
            #[cfg(not(mobile))]
            let stage = dir.join("stage"); // per test profile
            let store = Store::open(dir.clone(), files, stage);
            let relay = relay::Relay::load(&dir);
            app.manage(chat::Chat::load(&dir));
            app.manage(history::History::open(&dir));
            app.manage(App { store, relay, viewing: Mutex::default() });
            relay::start(app.handle().clone());
            let w = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::default());
            #[cfg(desktop)]
            let w = desktop_window(w, &dir);
            w.build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            boot,
            foreground,
            insets,
            appearance,
            haptic,
            file_thumb,
            probe,
            join,
            sso,
            sso_wait,
            open_url,
            unlink,
            relay_info,
            reconnect,
            refresh,
            hold,
            accept_keys,
            contacts,
            lookup,
            resolve,
            departments,
            dept_members,
            reply_targets,
            messages,
            mark_read,
            mark_all_read,
            delete_message,
            save_group,
            delete_group,
            take_launch,
            stage_open,
            stage_write,
            stage_drop,
            file_action,
            send,
            set_settings,
            chat_viewing,
            used,
            chat::chat_status,
            chat::chat_rooms,
            chat::chat_open,
            chat::chat_messages,
            chat::chat_older,
            chat::chat_create,
            chat::chat_rename,
            chat::chat_invite,
            chat::chat_leave,
            chat::chat_mute,
            chat::chat_read,
            chat::chat_typing,
            chat::chat_delete,
            chat::chat_send,
            chat::chat_file,
            chat::chat_picture,
            chat::chat_alias,
            chat::chat_clear,
            chat::chat_account_name,
            chat::chat_search,
            chat::chat_around,
            chat::chat_media,
            chat::chat_link_ahead,
            chat::chat_save_all,
        ])
        .run(tauri::generate_context!())
        .expect("error while running PopupMessenger");
}
