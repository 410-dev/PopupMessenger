//! Linux: org.freedesktop.Notifications on the session bus (GNOME, KDE, Xfce, ...).

use super::{clicked, fallback, log, unread, Item};
use futures_util::StreamExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use zbus::zvariant::Value;
use zbus::{Connection, Proxy};

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";

struct Bus {
    proxy: Proxy<'static>,
    icon: PathBuf,
    /// Notification id -> key, of those that may still be on the screen or in the list.
    shown: Mutex<HashMap<u32, String>>,
    /// Lets the window opened by a click take the focus (Wayland).
    token: Mutex<String>,
}

static BUS: OnceLock<Bus> = OnceLock::new();

pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = listen(app).await {
            log(&format!("no session bus: {e}"));
        }
    });
}

async fn listen(app: AppHandle) -> zbus::Result<()> {
    let conn = Connection::session().await?;
    let proxy: Proxy<'static> = Proxy::new(&conn, NAME, PATH, NAME).await?;
    // Before the first notification, so that no click is missed.
    let mut signals = proxy.receive_all_signals().await?;
    // The AppImage installs no icon: one that every desktop can read.
    let icon = app.state::<crate::state::AppState>().dir.join("notification.png");
    let _ = std::fs::write(&icon, include_bytes!("../icons/128x128.png"));
    let _ = BUS.set(Bus { proxy, icon, shown: Mutex::default(), token: Mutex::default() });
    let Some(bus) = BUS.get() else { return Ok(()) };
    while let Some(m) = signals.next().await {
        let name = m.header().member().map(|n| n.to_string()).unwrap_or_default();
        let key = |id: u32| bus.shown.lock().unwrap().get(&id).cloned();
        match name.as_str() {
            "ActivationToken" => {
                if let Ok((id, token)) = m.body().deserialize::<(u32, String)>() {
                    if key(id).is_some() {
                        *bus.token.lock().unwrap() = token;
                    }
                }
            }
            "ActionInvoked" => {
                if let Ok((id, _action)) = m.body().deserialize::<(u32, String)>() {
                    if let Some(k) = key(id) {
                        clicked(&app, &k);
                    }
                }
            }
            "NotificationClosed" => {
                if let Ok((id, _reason)) = m.body().deserialize::<(u32, u32)>() {
                    bus.shown.lock().unwrap().remove(&id);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn show(app: &AppHandle, i: Item) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // A service that hangs must not swallow the message.
        match tokio::time::timeout(Duration::from_secs(5), post(&i)).await {
            Ok(Ok(id)) => {
                log(&format!("posted {id}"));
                // Read while it was being posted.
                if i.key != TEST && !unread(&app, &i.key) {
                    close(id).await;
                }
            }
            r => {
                log(&format!("failed: {}", r.map_or("timeout".into(), |r| r.err().map(|e| e.to_string()).unwrap_or_default())));
                fallback(&app, i);
            }
        }
    });
}

/// The room of the smoke test, which does not exist.
const TEST: &str = r#"["lan","testroom"]"#;

async fn post(i: &Item) -> zbus::Result<u32> {
    let bus = BUS.get().ok_or(zbus::Error::Failure("no session bus".into()))?;
    let summary = if i.title.is_empty() { i.from.clone() } else { format!("{} · {}", i.from, i.title) };
    // Services that know markup would read a "<" in the text as such.
    let caps: Vec<String> = bus.proxy.call("GetCapabilities", &()).await?;
    let text = if caps.iter().any(|c| c == "body-markup") { escape(&i.text) } else { i.text.clone() };
    let hints: HashMap<&str, Value> = HashMap::from([
        ("desktop-entry", Value::from("popup-messenger")),
        ("category", Value::from("im.received")),
        ("sound-name", Value::from("message-new-instant")),
        ("urgency", Value::from(1u8)),
    ]);
    let icon = bus.icon.to_string_lossy();
    let id: u32 = bus.proxy.call("Notify", &("PopupMessenger", 0u32, icon.as_ref(), summary.as_str(), text.as_str(), ["default", "열기"].as_slice(), hints, -1i32)).await?;
    bus.shown.lock().unwrap().insert(id, i.key.clone());
    Ok(id)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

async fn close(id: u32) {
    if let Some(bus) = BUS.get() {
        bus.shown.lock().unwrap().remove(&id);
        let _: zbus::Result<()> = bus.proxy.call("CloseNotification", &(id,)).await;
    }
}

pub fn sweep(app: &AppHandle) {
    let Some(bus) = BUS.get() else { return };
    let shown = bus.shown.lock().unwrap().clone();
    let gone: Vec<u32> = shown.iter().filter(|(_, k)| !unread(app, k)).map(|(id, _)| *id).collect();
    log(&format!("{} shown, {} read", shown.len(), gone.len()));
    tauri::async_runtime::spawn(async move {
        for id in gone {
            close(id).await;
        }
    });
}

/// The click's token, with which its window may take the focus. On the main thread.
pub fn token() -> String {
    BUS.get().map(|b| std::mem::take(&mut *b.token.lock().unwrap())).unwrap_or_default()
}

/// Wayland: the next window GDK brings to the front uses the token. (GTK's own
/// `set_startup_id` does this for X11 only.)
pub fn before_open(token: &str) {
    use gtk::glib::translate::ToGlibPtr;
    use gtk::prelude::ObjectExt;
    #[link(name = "gdk-3")]
    extern "C" {
        fn gdk_wayland_display_set_startup_notification_id(display: *mut gtk::gdk::ffi::GdkDisplay, id: *const std::ffi::c_char);
    }
    let (Some(d), Ok(t)) = (gtk::gdk::Display::default(), std::ffi::CString::new(token)) else { return };
    if !token.is_empty() && d.type_().name() == "GdkWaylandDisplay" {
        unsafe { gdk_wayland_display_set_startup_notification_id(d.to_glib_none().0, t.as_ptr()) }
    }
}

/// X11: the token goes to the window.
pub fn after_open(app: &AppHandle, label: &str, token: &str) {
    use gtk::prelude::{GtkWindowExt, ObjectExt};
    let x11 = gtk::gdk::Display::default().is_some_and(|d| d.type_().name() == "GdkX11Display");
    log(&format!("open {label}, x11 {x11}, token {}", !token.is_empty()));
    if x11 && !token.is_empty() {
        if let Some(w) = crate::ui::find(app, label).and_then(|w| w.gtk_window().ok()) {
            w.set_startup_id(token);
            w.present();
        }
    }
}
