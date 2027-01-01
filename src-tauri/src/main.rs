#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chat;
mod chat_host;
mod e2ee;
mod gpu;
mod history;
mod lan_chat;
#[cfg(feature = "live-test")]
mod livetest;
mod net;
mod notify;
mod paste;
mod preview;
mod relay;
mod relay_io;
mod shell;
mod state;
mod tray;
mod ui;
mod updater;
#[cfg(windows)]
mod windrop;

use serde_json::{json, Value};
use state::{AppState, Group, GroupView, Message, PeerView, Sent, Settings};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

// Commands that open windows are async: creating a window from a sync
// command deadlocks on Windows.

#[tauri::command]
fn me(st: State<AppState>) -> Value {
    json!({ "meta": st.my_meta(), "port": st.port, "os": std::env::consts::OS, "version": env!("CARGO_PKG_VERSION"),
            "gpu": { "choice": gpu::available(), "active": gpu::active() } })
}

#[tauri::command]
fn peers(st: State<AppState>) -> Vec<PeerView> {
    st.peers(false)
}

#[tauri::command]
fn get_settings(st: State<AppState>) -> Settings {
    st.settings.lock().unwrap().clone()
}

/// For the settings form: another user on the LAN already has this name.
#[tauri::command]
fn name_taken(st: State<AppState>, name: String) -> bool {
    let name = name.trim();
    !name.is_empty() && name != st.settings.lock().unwrap().name && st.name_in_use(name)
}

#[tauri::command]
async fn save_settings(app: AppHandle, s: Settings) -> Result<(), String> {
    let st = app.state::<AppState>();
    let name = s.name.trim().to_string();
    let renamed = !name.is_empty() && name != st.settings.lock().unwrap().name;
    let (gpu_was, s_gpu) = (st.settings.lock().unwrap().gpu_direct, s.gpu_direct);
    if renamed && st.name_in_use(&name) {
        return Err(format!("같은 네트워크에 '{name}' 사용자가 이미 있습니다. 다른 이름을 써 주세요."));
    }
    {
        let mut cur = st.settings.lock().unwrap();
        let dir = s.download_dir.trim();
        *cur = Settings {
            id: cur.id.clone(),
            status: cur.status, // changed from the tray only; the form may be stale
            name_custom: cur.name_custom || renamed,
            name: if name.is_empty() { cur.name.clone() } else { name },
            download_dir: if dir.is_empty() { cur.download_dir.clone() } else { dir.to_string() },
            max_files: s.max_files.clamp(0, 10_000),
            main_size: cur.main_size,
            start_tab: if ui::TABS.contains(&s.start_tab.as_str()) { s.start_tab.clone() } else { "people".into() },
            recent_max: s.recent_max.clamp(1, 30),
            people_max: s.people_max.clamp(10, 1000),
            dblclick: if s.dblclick == "chat" { "chat".into() } else { "note".into() },
            max_file_gb: if s.max_file_gb.is_finite() { s.max_file_gb.clamp(0.0, 1.0e6) } else { cur.max_file_gb },
            scan_span: s.scan_span.clamp(1, 1000),
            ..s
        };
        std::fs::create_dir_all(&cur.download_dir).map_err(|e| format!("다운로드 폴더: {e}"))?;
    }
    st.save_settings();
    if gpu_was != s_gpu {
        gpu::changed(&st.dir, s_gpu);
    }
    if st.settings.lock().unwrap().perf_mode {
        ui::warm(&app);
    } else {
        ui::cool(&app);
    }
    shell::apply(&app);
    tray::refresh(&app);
    let _ = app.emit("peers", ()); // display names depend on show_host
    st.scan.notify_one();
    relay::announce(&app);
    Ok(())
}

/// Kind and size of attachment paths for the compose window (folders are zipped when sent).
#[tauri::command]
fn stat_paths(paths: Vec<String>) -> Vec<Value> {
    paths
        .into_iter()
        .map(|p| match std::fs::metadata(&p) {
            Ok(m) => json!({ "path": p, "dir": m.is_dir(), "size": m.len(), "ok": true }),
            Err(_) => json!({ "path": p, "dir": false, "size": 0, "ok": false }),
        })
        .collect()
}

#[tauri::command]
async fn send_message(
    app: AppHandle,
    job: String,
    to: Vec<String>,
    text: String,
    files: Vec<String>,
    group: Option<String>,
    reveal: bool,
) -> Vec<net::SendResult> {
    net::send(app, job, to, text, files, group, reveal).await
}

#[tauri::command]
async fn open_compose(app: AppHandle, to: Vec<String>, files: Vec<String>, reply: Option<String>, text: Option<String>) {
    ui::open_compose(&app, to, files, reply, text);
}

#[tauri::command]
async fn open_group_compose(app: AppHandle, id: String) {
    ui::open_group_compose(&app, &id);
}

#[tauri::command]
fn groups(st: State<AppState>) -> Vec<GroupView> {
    st.groups()
}

/// Creates (empty id) or replaces a group.
#[tauri::command]
fn save_group(app: AppHandle, mut g: Group) -> Result<String, String> {
    g.name = g.name.trim().to_string();
    if g.name.is_empty() {
        return Err("그룹 이름을 입력하세요".into());
    }
    let st = app.state::<AppState>();
    let me = st.my_id();
    let mut seen = std::collections::HashSet::new();
    g.members.retain(|m| *m != me && seen.insert(m.clone()));
    if g.members.is_empty() {
        return Err("받는 사람을 한 명 이상 고르세요".into());
    }
    {
        let mut d = st.data.lock().unwrap();
        match d.groups.iter_mut().find(|x| !g.id.is_empty() && x.id == g.id) {
            Some(x) => *x = g.clone(),
            None => {
                g.id = state::new_id();
                d.groups.push(g.clone());
            }
        }
    }
    st.save_data();
    groups_changed(&app);
    Ok(g.id)
}

#[tauri::command]
fn delete_group(app: AppHandle, id: String) {
    let st = app.state::<AppState>();
    st.data.lock().unwrap().groups.retain(|g| g.id != id);
    st.save_data();
    groups_changed(&app);
}

/// Forgets a stale user (offline, not on the LAN, not a relay contact).
#[tauri::command]
fn forget_peer(app: AppHandle, id: String) -> Result<(), String> {
    app.state::<AppState>().forget_peer(&id)?;
    tray::refresh(&app);
    let _ = app.emit("peers", ());
    groups_changed(&app);
    Ok(())
}

/// Contact search, offline people included. With relays: LAN users and every
/// connection's contacts (plus an exact server lookup where the server only lists
/// people you have talked to). Without one: LAN users and people from the message history.
#[tauri::command]
async fn search_contacts(app: AppHandle, query: String) -> Value {
    let st = app.state::<AppState>();
    let q = query.trim().to_lowercase();
    let links = st.relay.links();
    let relay = !links.is_empty();
    let lookup_scope = |l: &relay::Link| l.cfg.lock().unwrap().policy["contacts"] == "lookup";
    let mut looked_up: Vec<String> = Vec::new();
    if q.chars().count() >= 2 && !q.contains('@') {
        for l in links.iter().filter(|l| l.online() && lookup_scope(l)) {
            if let Some(a) = relay::lookup(&app, l, query.trim()).await {
                looked_up.push(a);
            }
        }
    }
    let servers: Vec<Value> = links
        .iter()
        .map(|l| json!({ "id": l.id(), "label": l.cfg.lock().unwrap().label(), "online": l.online(), "lookup": lookup_scope(l) }))
        .collect();
    let label = |conn: &str| servers.iter().find(|s| s["id"] == conn).map(|s| s["label"].clone()).unwrap_or_default();
    let me = st.my_id();
    let mut out: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for p in st.peers(false) {
        let user = p.username.clone();
        let hay = format!("{} {} {} {} {}", p.display, p.name, p.host, p.ip, user).to_lowercase();
        let exact = looked_up.contains(&p.account);
        if !q.is_empty() && !hay.contains(&q) && !exact {
            continue;
        }
        seen.insert(p.id.clone());
        out.push(json!({
            "id": p.id, "display": p.display, "host": p.host, "ip": p.ip, "username": user, "online": p.online,
            "status": p.status, "reach": p.reach, "state": p.state,
            "source": if p.account.is_empty() { "lan" } else { "relay" },
            "conn": label(&p.conn),
        }));
    }
    if !relay {
        // People only known from received or sent messages.
        let d = st.data.lock().unwrap();
        let mut hist: Vec<(String, String, u64)> = Vec::new();
        for m in &d.inbox {
            hist.push((m.from_id.clone(), m.from_name.clone(), m.ts));
        }
        for s in &d.sent {
            for r in &s.to {
                hist.push((r.id.clone(), r.name.clone(), s.ts));
            }
        }
        hist.sort_by(|a, b| b.2.cmp(&a.2));
        for (id, name, ts) in hist {
            if id == me || id.is_empty() || seen.contains(&id) || (!q.is_empty() && !name.to_lowercase().contains(&q)) {
                continue;
            }
            seen.insert(id.clone());
            out.push(json!({
                "id": id, "display": name, "host": "", "ip": "", "username": "", "online": false, "status": "offline",
                "reach": false, "state": "off", "source": "history", "last": ts,
            }));
        }
    }
    out.truncate(500);
    json!({ "relay": relay, "servers": servers, "results": out })
}

#[tauri::command]
fn people(app: AppHandle) -> Vec<Value> {
    relay::people(&app)
}

/// Departments of every relay connection with their members' devices.
#[tauri::command]
fn departments(app: AppHandle) -> Vec<Value> {
    relay::departments(&app)
}

/// Who an address (protocol 9.1) reaches, checked by the server that would send to it.
#[tauri::command]
async fn relay_resolve(app: AppHandle, address: String) -> Result<Value, String> {
    relay::check_address(&app, &address).await
}

#[tauri::command]
async fn open_main(app: AppHandle, tab: String, focus: Option<Value>) {
    ui::open_main(&app, &tab, focus.unwrap_or_default());
}

#[tauri::command]
async fn open_room(app: AppHandle, conn: String, room: String) {
    ui::open_room(&app, &conn, &room);
}

/// Which chat room this window shows while it has the focus: no notifications for it.
#[tauri::command]
fn chat_viewing(st: State<AppState>, window: tauri::WebviewWindow, conn: String, room: String) {
    let mut v = st.viewing.lock().unwrap();
    if room.is_empty() {
        v.remove(window.label());
    } else {
        v.insert(window.label().to_string(), (conn, room));
    }
}

/// A key, the mouse or a finger was used in a window. Returns after how long without it
/// the user counts as away (ms).
#[tauri::command]
fn used(st: State<AppState>) -> u64 {
    let was = st.in_use();
    st.used.store(state::now_ms(), std::sync::atomic::Ordering::Relaxed);
    if !was {
        st.back.notify_waiters();
    }
    state::away_after()
}

/// Lets the page read a video the user is about to send, to make a still of it.
#[tauri::command]
fn video_open(app: AppHandle, r#ref: String) -> Result<(), String> {
    let p = std::path::Path::new(&r#ref);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !p.is_file() || history::kind_of(&name, 0) != "video" {
        return Err("동영상이 아닙니다".into());
    }
    app.asset_protocol_scope().allow_file(p).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_status(app: AppHandle, status: state::Status) {
    tray::set_status(&app, status);
}

fn groups_changed(app: &AppHandle) {
    tray::refresh(app);
    let _ = app.emit("groups", ());
}

#[tauri::command]
async fn open_picker(app: AppHandle, files: Vec<String>) {
    ui::open_picker(&app, files);
}

#[tauri::command]
async fn open_message(app: AppHandle, id: String) {
    ui::open_popup(&app, &id);
}

#[tauri::command]
async fn open_settings(app: AppHandle) {
    ui::open_settings(&app);
}

/// Returns a message and marks it read.
#[tauri::command]
fn get_message(app: AppHandle, id: String) -> Option<Message> {
    let st = app.state::<AppState>();
    let (m, changed) = {
        let mut d = st.data.lock().unwrap();
        let m = d.inbox.iter_mut().find(|m| m.id == id)?;
        let changed = !m.read;
        m.read = true;
        (m.clone(), changed)
    };
    if changed {
        st.save_data();
        tray::refresh(&app);
        notify::sweep(&app);
        let _ = app.emit("inbox", ());
    }
    Some(m)
}

#[tauri::command]
fn inbox(st: State<AppState>) -> Vec<Message> {
    st.data.lock().unwrap().inbox.clone()
}

#[tauri::command]
fn delete_message(app: AppHandle, id: String) {
    let st = app.state::<AppState>();
    st.data.lock().unwrap().inbox.retain(|m| m.id != id);
    st.save_data();
    tray::refresh(&app);
    notify::sweep(&app);
    let _ = app.emit("inbox", ());
}

#[tauri::command]
fn mark_all_read(app: AppHandle) {
    let st = app.state::<AppState>();
    st.data.lock().unwrap().inbox.iter_mut().for_each(|m| m.read = true);
    st.save_data();
    tray::refresh(&app);
    notify::sweep(&app);
    let _ = app.emit("inbox", ());
}

#[tauri::command]
fn sent_list(st: State<AppState>) -> Vec<Sent> {
    st.data.lock().unwrap().sent.clone()
}

#[tauri::command]
fn get_sent(st: State<AppState>, id: String) -> Option<Sent> {
    st.data.lock().unwrap().sent.iter().find(|s| s.id == id).cloned()
}

#[tauri::command]
fn delete_sent(app: AppHandle, id: String) {
    let st = app.state::<AppState>();
    st.data.lock().unwrap().sent.retain(|s| s.id != id);
    st.save_data();
    let _ = app.emit("sent", ());
}

#[tauri::command]
async fn open_sent(app: AppHandle, id: String) {
    ui::open_sent(&app, &id);
}

#[tauri::command]
fn spare_ready(app: AppHandle, window: tauri::WebviewWindow) {
    ui::spare_ready(&app, window.label());
}

#[tauri::command]
fn cancel_recv(st: State<AppState>, id: String) {
    if let Some(c) = st.cancels.lock().unwrap().get(&id) {
        c.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
fn open_path(app: AppHandle, path: String, reveal: bool) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let o = app.opener();
    let r = if reveal { o.reveal_item_in_dir(&path) } else { o.open_path(&path, None::<&str>) };
    r.map_err(|e| e.to_string())
}

/// Opens a link from a received message in the default browser. Message text is
/// untrusted, so only plain http(s) URLs with a host and no embedded credentials pass.
#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let u = tauri::Url::parse(&url).map_err(|_| "올바른 주소가 아닙니다".to_string())?;
    let safe = url.len() <= 2048
        && matches!(u.scheme(), "http" | "https")
        && u.host_str().is_some_and(|h| !h.is_empty())
        && u.username().is_empty()
        && u.password().is_none();
    if !safe {
        return Err("열 수 없는 주소입니다".into());
    }
    app.opener().open_url(u.as_str(), None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
async fn pick_files(app: AppHandle) -> Vec<String> {
    use tauri_plugin_dialog::DialogExt;
    app.dialog()
        .file()
        .blocking_pick_files()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|f| f.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[tauri::command]
async fn pick_dir(app: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    let p = app.dialog().file().blocking_pick_folder()?.into_path().ok()?;
    Some(p.to_string_lossy().into_owned())
}

#[tauri::command]
fn rescan(app: AppHandle) {
    app.state::<AppState>().scan.notify_one();
    relay::refresh(&app);
}

#[tauri::command]
fn relay_info(app: AppHandle) -> Value {
    relay::info(&app)
}

/// This device's "relay receive" setting on connection `id`; `mode` sets it.
#[tauri::command]
async fn relay_hold(app: AppHandle, id: String, mode: Option<String>) -> Result<String, String> {
    relay::hold(&app, &id, mode.as_deref()).await
}

/// Contacts the server at `url` for `tenancy` and returns its identity and policy for
/// the user to confirm.
#[tauri::command]
async fn relay_probe(app: AppHandle, url: String, tenancy: String) -> Result<Value, String> {
    relay::probe(&app, &url, &tenancy).await
}

/// Adds a connection. `mode`: "device" (servers without accounts), "login" or "register".
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn relay_join(
    app: AppHandle,
    url: String,
    tls: bool,
    fingerprint: String,
    tenancy: String,
    mode: String,
    user: String,
    pass: String,
) -> Result<Value, String> {
    relay::join(&app, &url, tls, &fingerprint, &tenancy, &mode, &user, &pass).await
}

/// Starts signing in through the browser, which this opens (relay_io::app_login).
#[tauri::command]
async fn relay_sso(app: AppHandle, url: String, tls: bool, fingerprint: String, tenancy: String) -> Result<Value, String> {
    let name = app.state::<AppState>().host.clone();
    let r = relay_io::app_login(&url, tls, &fingerprint, &tenancy, &name, None).await?;
    use tauri_plugin_opener::OpenerExt;
    app.opener().open_url(r["url"].as_str().unwrap_or(""), None::<&str>).map_err(|e| e.to_string())?;
    Ok(r)
}

/// Waits a while for the browser: {user, pass} for `relay_join`, or {pending}.
#[tauri::command]
async fn relay_sso_wait(url: String, tls: bool, fingerprint: String, tenancy: String, poll: String) -> Result<Value, String> {
    relay_io::app_login(&url, tls, &fingerprint, &tenancy, "", Some(&poll)).await
}

#[tauri::command]
async fn relay_disconnect(app: AppHandle, id: String) {
    relay::disconnect(&app, &id).await;
}

#[tauri::command]
fn relay_reconnect(app: AppHandle, id: String) {
    relay::reconnect(&app, &id);
}

#[tauri::command]
fn relay_accept_keys(app: AppHandle, id: String) {
    relay::accept_keys(&app, &id);
}

/// A small picture of a file about to be sent.
#[tauri::command]
async fn file_thumb(r#ref: String) -> Result<String, String> {
    chat::picture(std::path::Path::new(&r#ref), chat::Size::Thumb).await
}

/// This app's page in the system's notification settings.
#[tauri::command]
fn open_notification_settings(app: AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = match std::env::consts::OS {
        "macos" => format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={}", app.config().identifier),
        "windows" => "ms-settings:notifications".to_string(),
        _ => return Err("데스크톱 환경의 설정에서 알림을 여세요".into()),
    };
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
async fn open_relay_setup(app: AppHandle) {
    ui::open_relay_setup(&app);
}

/// `POPUPMESSENGER_PROFILE=<name>` runs a separate instance for testing: its own
/// data folder, no single-instance hand-off, and no autostart/context-menu registration.
pub fn profile() -> Option<String> {
    std::env::var("POPUPMESSENGER_PROFILE")
        .ok()
        .filter(|p| !p.is_empty() && p.len() <= 32 && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();

    let context = tauri::generate_context!();
    #[cfg(target_os = "linux")]
    gpu::init(gpu::data_dir(&context.config().identifier));
    let restarted = gpu::restarted();

    let mut builder = tauri::Builder::default();
    if profile().is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, cwd| {
            let files = shell::files_from_args(&argv, &cwd);
            if files.is_empty() {
                ui::open_main(app, "", Value::Null);
            } else {
                shell::queue_files(app, files);
            }
        }));
    }
    builder
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--autostart"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            me,
            gpu::gpu_works,
            gpu::restart,
            peers,
            get_settings,
            name_taken,
            save_settings,
            send_message,
            open_compose,
            open_group_compose,
            groups,
            save_group,
            delete_group,
            open_main,
            open_room,
            chat_viewing,
            used,
            video_open,
            paste::paste_open,
            paste::paste_write,
            paste::paste_drop,
            paste::paste_native,
            updater::update_status,
            updater::update_check,
            updater::update_install,
            updater::unsent,
            #[cfg(feature = "live-test")]
            livetest::live_out,
            set_status,
            forget_peer,
            search_contacts,
            people,
            departments,
            relay_resolve,
            open_picker,
            open_message,
            open_settings,
            get_message,
            inbox,
            delete_message,
            mark_all_read,
            sent_list,
            get_sent,
            delete_sent,
            open_sent,
            spare_ready,
            cancel_recv,
            open_path,
            stat_paths,
            open_url,
            pick_files,
            pick_dir,
            rescan,
            relay_info,
            relay_hold,
            relay_probe,
            relay_join,
            relay_sso,
            relay_sso_wait,
            relay_disconnect,
            relay_reconnect,
            relay_accept_keys,
            open_relay_setup,
            open_notification_settings,
            file_thumb,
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
            lan_chat::lan_chat_rooms,
            lan_chat::lan_chat_open,
            lan_chat::lan_chat_messages,
            lan_chat::lan_chat_older,
            lan_chat::lan_chat_create,
            lan_chat::lan_chat_send,
            lan_chat::lan_chat_read,
            lan_chat::lan_chat_typing,
            lan_chat::lan_chat_delete,
            lan_chat::lan_chat_mute,
            lan_chat::lan_chat_alias,
            lan_chat::lan_chat_clear,
            lan_chat::lan_chat_file,
            lan_chat::lan_chat_picture,
            lan_chat::lan_chat_search,
            lan_chat::lan_chat_around,
            lan_chat::lan_chat_media,
            lan_chat::lan_chat_save_all
        ])
        .on_window_event(|w, e| {
            match e {
                tauri::WindowEvent::CloseRequested { .. } => ui::remember_size(w),
                tauri::WindowEvent::Destroyed => ui::forget(w.app_handle(), w.label()),
                _ => {}
            }
        })
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let mut dir = app.path().app_data_dir()?;
            if let Some(p) = profile() {
                let name = format!("{}.profile-{p}", dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                dir = dir.with_file_name(name);
            }
            std::fs::create_dir_all(&dir)?;
            let mut settings = AppState::load_settings(&dir);
            if settings.auto_online {
                settings.status = state::Status::Online;
            }
            let dl = match profile() {
                Some(_) => dir.join("received"),
                None => app.path().download_dir().map(|d| d.join("PopupMessenger")).unwrap_or_else(|_| dir.join("received")),
            };
            let (tcp, udp, port) = net::bind().ok_or("55000~65500 범위에 사용 가능한 포트가 없습니다")?;
            app.manage(chat::Chat::load(&dir));
            app.manage(history::History::open(&dir));
            paste::clean(&dir);
            app.manage(updater::Updater::default());
            app.manage(lan_chat::LanChat::load(&dir));
            app.manage(AppState::new(dir, port, settings, dl));
            app.state::<AppState>().save_settings();

            let h = app.handle().clone();
            shell::apply(&h);
            notify::start(&h);
            tray::create(&h)?;
            net::start(h.clone(), tcp, udp);
            relay::rebuild_peers(&h);
            relay::start(h.clone());
            updater::start(&h);
            #[cfg(feature = "live-test")]
            livetest::start(&h);
            let files = if restarted { vec![] } else { shell::files_from_args(&args, &cwd) };
            // Started at login, it waits in the tray; started by hand, it opens.
            if files.is_empty() && (restarted || !args.iter().any(|a| a == "--autostart")) {
                ui::open_main(&h, "", Value::Null);
            }
            shell::queue_files(&h, files);
            ui::warm(&h);
            Ok(())
        })
        .build(context)
        .expect("failed to start PopupMessenger")
        .run(|_app, e| match e {
            // Closing the last window leaves the app in the tray.
            RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
            // macOS: the Dock icon, or opening the app again.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { has_visible_windows: false, .. } => ui::open_main(_app, "", Value::Null),
            // macOS: files/folders handed over by LaunchServices ("Open With", drop on the app).
            #[cfg(target_os = "macos")]
            RunEvent::Opened { urls } => {
                let files = urls
                    .iter()
                    .filter_map(|u| u.to_file_path().ok())
                    .filter(|p| p.exists())
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                shell::queue_files(_app, files);
            }
            _ => {}
        });
}
