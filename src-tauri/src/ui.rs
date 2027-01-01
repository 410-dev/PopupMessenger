//! Every window loads the same page; the view object picks what it shows.
//!
//! Efficiency mode: windows are created on demand and destroyed on close, so an
//! idle app keeps no webview alive (a slow PC briefly shows a blank window).
//! Performance mode: one hidden "spare" window has the page loaded in advance.
//! Opening a window hands the view to the spare, which renders and then shows
//! itself, and a new spare is prepared in the background. Such windows keep
//! their spare label, so `aliases` maps logical labels to real ones.

use crate::state::AppState;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, LogicalSize, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

/// Delay before preparing the next spare, so it does not compete with the window being shown.
const REWARM_DELAY: Duration = Duration::from_millis(1500);

pub fn find(app: &AppHandle, label: &str) -> Option<WebviewWindow> {
    let real = app.state::<AppState>().aliases.lock().unwrap().get(label).cloned();
    app.get_webview_window(real.as_deref().unwrap_or(label))
}

/// Smallest useful sizes: the main and chat windows, and the small ones.
const MIN_MAIN: (f64, f64) = (360.0, 420.0);
const MIN: (f64, f64) = (300.0, 180.0);

fn min_size(label: &str) -> (f64, f64) {
    match label.split('-').next() {
        Some("main" | "room" | "picker" | "settings" | "relay") => MIN_MAIN,
        Some("compose") => (360.0, 380.0),
        _ => MIN,
    }
}

fn open(app: &AppHandle, label: &str, view: Value, title: &str, size: (f64, f64), on_top: bool) {
    let min = min_size(label);
    if let Some(w) = find(app, label) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    if let Some(w) = take_spare(app) {
        app.state::<AppState>().aliases.lock().unwrap().insert(label.to_string(), w.label().to_string());
        let _ = w.set_title(title);
        let _ = w.set_min_size(Some(LogicalSize::new(min.0, min.1)));
        let _ = w.set_size(LogicalSize::new(size.0, size.1));
        let _ = w.set_always_on_top(on_top);
        #[cfg(target_os = "macos")]
        let _ = w.set_visible_on_all_workspaces(on_top);
        let _ = w.center();
        // The page renders the view, then shows and focuses its own window.
        let _ = w.eval(&format!("window.__boot({view});"));
        schedule_warm(app);
        return;
    }
    let b = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
        .title(title)
        .inner_size(size.0, size.1)
        .min_inner_size(min.0, min.1)
        .center()
        .always_on_top(on_top)
        .focused(true)
        .initialization_script(&format!("window.__VIEW={view};"));
    // macOS: popups must also appear on the current Space / over full-screen apps.
    #[cfg(target_os = "macos")]
    let b = b.visible_on_all_workspaces(on_top);
    #[cfg(windows)]
    let b = b.disable_drag_drop_handler(); // see windrop.rs
    let b = profile_webview(app, b);
    #[cfg(feature = "live-test")]
    let b = b.focused(false).background_throttling(tauri::utils::config::BackgroundThrottlingPolicy::Disabled);
    let _w = b.build();
    #[cfg(windows)]
    if let Ok(w) = &_w {
        crate::windrop::attach(w);
    }
}

/// Test profiles (see `profile()`) keep their own WebView2 data folder, and
/// `POPUPMESSENGER_CDP_PORT` opens the remote debugging port so tests can drive the
/// windows. The other browser flags are wry's defaults, which this replaces.
fn profile_webview<'a>(app: &AppHandle, b: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    if crate::profile().is_none() {
        return b;
    }
    let b = b.data_directory(app.state::<AppState>().dir.join("webview"));
    #[cfg(windows)]
    if let Some(p) = std::env::var("POPUPMESSENGER_CDP_PORT").ok().and_then(|p| p.parse::<u16>().ok()) {
        return b.additional_browser_args(&format!(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={p}"
        ));
    }
    b
}

fn take_spare(app: &AppHandle) -> Option<WebviewWindow> {
    let st = app.state::<AppState>();
    let mut spare = st.spare.lock().unwrap();
    match spare.as_ref() {
        Some((label, true)) => {
            let w = app.get_webview_window(label);
            *spare = None;
            w
        }
        _ => None,
    }
}

/// Creates the hidden spare window if performance mode is on and none exists.
pub fn warm(app: &AppHandle) {
    let st = app.state::<AppState>();
    if !st.settings.lock().unwrap().perf_mode {
        return;
    }
    let label = {
        let mut spare = st.spare.lock().unwrap();
        if spare.is_some() {
            return;
        }
        let label = format!("spare-{}", next(app));
        *spare = Some((label.clone(), false));
        label
    };
    let b = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
        .inner_size(400.0, 400.0)
        .min_inner_size(MIN.0, MIN.1)
        .visible(false)
        .focused(false)
        .initialization_script("window.__SPARE=true;");
    #[cfg(windows)]
    let b = b.disable_drag_drop_handler(); // see windrop.rs
    let b = profile_webview(app, b);
    match b.build() {
        #[cfg(windows)]
        Ok(w) => crate::windrop::attach(&w),
        #[cfg(not(windows))]
        Ok(_) => {}
        Err(_) => *st.spare.lock().unwrap() = None,
    }
}

fn schedule_warm(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(REWARM_DELAY).await;
        warm(&app);
    });
}

/// Called by the spare page once its script is loaded.
pub fn spare_ready(app: &AppHandle, label: &str) {
    if let Some((l, ready)) = app.state::<AppState>().spare.lock().unwrap().as_mut() {
        if l == label {
            *ready = true;
        }
    }
}

/// A note being read or written, people being picked, a server being joined: not a good
/// moment to start again.
pub fn small_windows(app: &AppHandle) -> bool {
    let st = app.state::<AppState>();
    let names: std::collections::HashMap<String, String> = st.aliases.lock().unwrap().iter().map(|(k, v)| (v.clone(), k.clone())).collect();
    let spare = st.spare.lock().unwrap().as_ref().map(|s| s.0.clone());
    app.webview_windows().keys().filter(|l| Some(*l) != spare.as_ref()).any(|l| {
        let name = names.get(l).unwrap_or(l);
        !["main", "room", "settings", "toast"].contains(&name.split('-').next().unwrap_or(""))
    })
}

/// Drops the spare when performance mode is turned off.
pub fn cool(app: &AppHandle) {
    let label = app.state::<AppState>().spare.lock().unwrap().take().map(|s| s.0);
    if let Some(w) = label.and_then(|l| app.get_webview_window(&l)) {
        let _ = w.destroy();
    }
}

/// Forgets aliases and spare state of a destroyed window.
pub fn forget(app: &AppHandle, real: &str) {
    crate::updater::forget(app, real);
    let st = app.state::<AppState>();
    st.viewing.lock().unwrap().remove(real);
    // Without its main window the app lives in the menu bar only.
    #[cfg(target_os = "macos")]
    if real == "main" || st.aliases.lock().unwrap().get("main").is_some_and(|v| v == real) {
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    }
    st.aliases.lock().unwrap().retain(|_, v| v != real);
    let mut spare = st.spare.lock().unwrap();
    if spare.as_ref().is_some_and(|s| s.0 == real) {
        *spare = None;
    }
}

fn next(app: &AppHandle) -> u32 {
    app.state::<AppState>().seq.fetch_add(1, Ordering::Relaxed)
}

pub fn close(app: &AppHandle, label: &str) {
    if let Some(w) = find(app, label) {
        let _ = w.close();
    }
}

pub fn open_popup(app: &AppHandle, id: &str) {
    let name = app
        .state::<AppState>()
        .data
        .lock()
        .unwrap()
        .inbox
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.from_name.clone())
        .unwrap_or_default();
    open(app, &format!("popup-{id}"), json!({ "v": "popup", "id": id }), &format!("쪽지 - {name}"), (420.0, 320.0), true);
}

pub fn open_sent(app: &AppHandle, id: &str) {
    open(app, &format!("sent-{id}"), json!({ "v": "sent", "id": id }), "보낸 쪽지", (420.0, 320.0), false);
}

/// `reply`: id of the inbox message being answered; it is quoted below the text.
pub fn open_compose(app: &AppHandle, to: Vec<String>, files: Vec<String>, reply: Option<String>, text: Option<String>) {
    let label = format!("compose-{}", next(app));
    let title = if reply.is_some() { "답장" } else { "쪽지 쓰기" };
    open(app, &label, json!({ "v": "compose", "to": to, "files": files, "reply": reply, "text": text }), title, (480.0, 480.0), false);
}

pub fn open_group_compose(app: &AppHandle, group: &str) {
    let label = format!("compose-{}", next(app));
    open(app, &label, json!({ "v": "compose", "to": [], "files": [], "group": group }), "그룹 쪽지 쓰기", (480.0, 500.0), false);
}

pub const TABS: [&str; 4] = ["people", "chat", "notes", "groups"];

/// The main window opens the size it was closed at; the first time tall and narrow, as
/// far as the screen allows.
fn main_size(app: &AppHandle) -> (f64, f64) {
    let saved = app.state::<AppState>().settings.lock().unwrap().main_size;
    let (w, h) = saved.unwrap_or((440.0, 780.0));
    match app.primary_monitor() {
        Ok(Some(m)) => {
            let area = m.work_area().size.to_logical::<f64>(m.scale_factor());
            // The title bar comes on top.
            (w.min(area.width), h.min(area.height - 48.0))
        }
        _ => (w, h),
    }
}

pub fn remember_size(w: &tauri::Window) {
    let app = w.app_handle();
    let main = app.state::<AppState>().aliases.lock().unwrap().get("main").cloned();
    if w.label() != main.as_deref().unwrap_or("main") || w.is_maximized().unwrap_or(false) || w.is_fullscreen().unwrap_or(false) {
        return;
    }
    if let (Ok(size), Ok(k)) = (w.inner_size(), w.scale_factor()) {
        let s = size.to_logical::<f64>(k);
        app.state::<AppState>().settings.lock().unwrap().main_size = Some((s.width.max(MIN_MAIN.0), s.height.max(MIN_MAIN.1)));
        app.state::<AppState>().save_settings();
    }
}

/// The main window, on `tab` ("people", "chat", "notes" or "groups"), and there on
/// `focus` ("search", or {conn, room}).
pub fn open_main(app: &AppHandle, tab: &str, focus: Value) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    let view = json!({ "v": "main", "tab": tab, "focus": focus });
    if let Some(w) = find(app, "main") {
        let _ = w.emit_to(w.label(), "goto", &view);
    }
    open(app, "main", view, "PopupMessenger", main_size(app), false);
}

/// One chat room in a window of its own; any number of them side by side.
pub fn open_room(app: &AppHandle, conn: &str, room: &str) {
    open(app, &format!("room-{conn}-{room}"), json!({ "v": "room", "conn": conn, "room": room }), "채팅", (460.0, 620.0), false);
}

/// "Someone wrote", in the corner of the screen, where notify.rs cannot use the
/// system's notifications. Takes no focus and goes away by itself;
/// a newer one takes its place.
pub fn open_toast(app: &AppHandle, view: Value) {
    const W: f64 = 340.0;
    const H: f64 = 92.0;
    const GAP: f64 = 16.0;
    if let Some(w) = app.get_webview_window("toast") {
        let _ = w.emit_to("toast", "toast", &view);
        return;
    }
    let app = app.clone();
    // From a background task: creating a window is the main thread's business.
    let _ = app.clone().run_on_main_thread(move || {
        let b = WebviewWindowBuilder::new(&app, "toast", WebviewUrl::App("index.html".into()))
            .title("PopupMessenger")
            .inner_size(W, H)
            // Not `resizable(false)`: GTK then makes the window at least 200 high.
            .min_inner_size(W, H)
            .max_inner_size(W, H)
            .decorations(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .focused(false)
            .visible_on_all_workspaces(true)
            .initialization_script(&format!("window.__VIEW={view};"));
        let b = match app.primary_monitor() {
            Ok(Some(m)) => {
                let k = m.scale_factor();
                let area = m.work_area();
                let (p, s) = (area.position.to_logical::<f64>(k), area.size.to_logical::<f64>(k));
                b.position(p.x + s.width - W - GAP, p.y + s.height - H - GAP)
            }
            _ => b,
        };
        let _ = profile_webview(&app, b).build();
    });
}

pub fn open_picker(app: &AppHandle, files: Vec<String>) {
    let label = format!("picker-{}", next(app));
    let title = if files.is_empty() { "받는 사람".to_string() } else { format!("받는 사람 - 파일 {}개", files.len()) };
    open(app, &label, json!({ "v": "pick", "files": files }), &title, (400.0, 560.0), true);
}

pub fn open_inbox(app: &AppHandle) {
    open_main(app, "notes", Value::Null);
}

pub fn open_relay_setup(app: &AppHandle) {
    open(app, "relay-setup", json!({ "v": "relaysetup" }), "릴레이 서버 연결", (480.0, 600.0), false);
}

pub fn open_settings(app: &AppHandle) {
    open(app, "settings", json!({ "v": "settings" }), "설정", (720.0, 600.0), false);
}

pub fn open_receiving(app: &AppHandle, id: &str, from: &str, count: usize, total: u64) {
    open(
        app,
        &format!("recv-{id}"),
        json!({ "v": "recv", "id": id, "from": from, "count": count, "total": total }),
        "수신 중",
        (360.0, 170.0),
        true,
    );
}
