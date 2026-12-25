//! "Someone wrote" as a notification of the desktop: macOS notification center
//! (mac_notify.rs), Windows toasts (win_notify.rs), the freedesktop notification service
//! on Linux (linux_notify.rs). Where that does not work, a window of our own.
//!
//! What a notification is about is its key, a JSON array: [conn, room] for a chat room
//! and ["", id] for a note.

use crate::state::AppState;
use crate::ui;
use serde_json::json;
use tauri::{AppHandle, Manager};

#[cfg(target_os = "linux")]
#[path = "linux_notify.rs"]
mod os;
#[cfg(target_os = "macos")]
#[path = "mac_notify.rs"]
mod os;
#[cfg(windows)]
#[path = "win_notify.rs"]
mod os;

#[derive(Clone)]
pub struct Item {
    pub key: String,
    /// Who wrote.
    pub from: String,
    /// The room, for a group.
    pub title: String,
    pub text: String,
}

fn parse(key: &str) -> Option<(String, String)> {
    serde_json::from_str(key).ok()
}

/// Shortens what goes into a notification, and says something when there is no text.
fn body(text: &str, files: &[&str]) -> String {
    let t = text.trim();
    if t.is_empty() { files.join(", ") } else { t.chars().take(200).collect() }
}

pub fn start(app: &AppHandle) {
    os::start(app);
    if crate::profile().is_some() && std::env::var_os("POPUPMESSENGER_NOTIFY_TEST").is_some() {
        test(app.clone());
    }
}

pub fn chat(app: &AppHandle, conn: &str, room: &str, title: &str, from: &str, text: &str, files: &[&str]) {
    os::show(app, Item { key: json!([conn, room]).to_string(), from: from.into(), title: title.into(), text: body(text, files) });
}

pub fn note(app: &AppHandle, id: &str) {
    let item = {
        let st = app.state::<AppState>();
        let d = st.data.lock().unwrap();
        let Some(m) = d.inbox.iter().find(|m| m.id == id) else { return };
        let files: Vec<&str> = m.files.iter().map(|f| f.name.as_str()).collect();
        let text = body(&m.text, &files);
        Item { key: json!(["", id]).to_string(), from: m.from_name.clone(), title: "쪽지".into(), text: if text.is_empty() { "쪽지를 보냈습니다".into() } else { text } }
    };
    os::show(app, item);
}

/// The system does not show it: a window in the corner for a chat, the note itself.
fn fallback(app: &AppHandle, i: Item) {
    log("own window instead");
    match parse(&i.key) {
        Some((conn, id)) if conn.is_empty() => {
            let a = app.clone();
            let _ = app.run_on_main_thread(move || ui::open_popup(&a, &id));
        }
        Some((conn, room)) => ui::open_toast(app, json!({ "v": "toast", "conn": conn, "room": room, "title": i.title, "from": i.from, "text": i.text })),
        None => {}
    }
}

/// The user clicked it.
fn clicked(app: &AppHandle, key: &str) {
    log(&format!("clicked {key}"));
    let Some((conn, id)) = parse(key) else { return };
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "linux")]
        let token = os::token();
        #[cfg(target_os = "linux")]
        os::before_open(&token);
        let label = if !conn.is_empty() {
            ui::open_main(&a, "chat", json!({ "conn": conn, "room": id }));
            "main".to_string()
        } else if a.state::<AppState>().data.lock().unwrap().inbox.iter().any(|m| m.id == id) {
            ui::open_popup(&a, &id);
            format!("popup-{id}")
        } else {
            ui::open_inbox(&a);
            "main".to_string()
        };
        #[cfg(target_os = "linux")]
        os::after_open(&a, &label, &token);
        #[cfg(not(target_os = "linux"))]
        let _ = label;
    });
}

fn unread(app: &AppHandle, key: &str) -> bool {
    match parse(key) {
        Some((conn, id)) if conn.is_empty() => app.state::<AppState>().data.lock().unwrap().inbox.iter().any(|m| m.id == id && !m.read),
        Some((conn, room)) if conn == crate::lan_chat::LAN => crate::lan_chat::has_unread(app, &room),
        Some((conn, room)) => crate::chat::has_unread(app, &conn, &room),
        None => false,
    }
}

/// Takes back the notifications of what was read meanwhile (here or on another device)
/// or deleted.
pub fn sweep(app: &AppHandle) {
    os::sweep(app);
}

fn log(what: &str) {
    if crate::profile().is_some() {
        eprintln!("notify: {what}");
    }
}

/// POPUPMESSENGER_NOTIFY_TEST, in a test profile: a few notifications, then what is left
/// of them ("hold": they stay, to be clicked; "note": a received note).
fn test(app: AppHandle) {
    use std::time::Duration;
    let mode = std::env::var("POPUPMESSENGER_NOTIFY_TEST").unwrap_or_default();
    tauri::async_runtime::spawn(async move {
        if mode == "note" {
            tokio::time::sleep(Duration::from_secs(8)).await;
            let m = json!({ "id": format!("test{}", crate::state::now_ms()), "from_id": "test", "from_name": "김철수", "from_ip": "", "text": "쪽지 시험", "files": [], "ts": crate::state::now_ms(), "read": false });
            if let Ok(m) = serde_json::from_value(m) {
                crate::net::deliver(&app, m);
            }
            return;
        }
        for i in 1..=3 {
            tokio::time::sleep(Duration::from_secs(8)).await;
            chat(&app, "lan", "testroom", "배포 준비", "김철수", &format!("알림 시험 {i} <b>&amp;"), &[]);
        }
        if mode != "hold" {
            tokio::time::sleep(Duration::from_secs(10)).await;
            sweep(&app);
            tokio::time::sleep(Duration::from_secs(3)).await;
            sweep(&app);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_text() {
        assert_eq!(parse(&json!(["c", "r\"1"]).to_string()), Some(("c".into(), "r\"1".into())));
        assert_eq!(parse("nonsense"), None);
        assert_eq!(body("  hi \n", &["a.txt"]), "hi");
        assert_eq!(body(" ", &["a.txt", "b.txt"]), "a.txt, b.txt");
        assert_eq!(body(&"가".repeat(500), &[]).chars().count(), 200);
    }
}
