//! Windows: toast notifications, kept in the notification center.

use super::{clicked, fallback, log, unread, Item};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};
use windows::core::{IInspectable, HSTRING};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{NotificationSetting, ToastFailedEventArgs, ToastNotification, ToastNotificationManager};

/// The name Windows knows the app by; the same as the installer's shortcut has.
static ID: OnceLock<HSTRING> = OnceLock::new();
/// Tag -> key and notification. Holding on to it keeps its click handler.
static SHOWN: Mutex<Option<HashMap<String, (String, ToastNotification)>>> = Mutex::new(None);
const GROUP: &str = "messages";

pub fn start(app: &AppHandle) {
    let id = app.config().identifier.clone();
    let icon = app.state::<crate::state::AppState>().dir.join("notification.png");
    let _ = std::fs::write(&icon, include_bytes!("../icons/128x128.png"));
    // Without this only an app with a start menu shortcut may post.
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok((k, _)) = hkcu.create_subkey(format!("Software\\Classes\\AppUserModelId\\{id}")) {
        let _ = k.set_value("DisplayName", &"PopupMessenger");
        let _ = k.set_value("IconUri", &icon.to_string_lossy().as_ref());
    }
    let id = ID.get_or_init(|| HSTRING::from(id));
    // Those of an earlier run would do nothing when clicked.
    std::thread::spawn(move || {
        let _ = ToastNotificationManager::History().and_then(|h| h.ClearWithId(id));
    });
}

pub fn show(app: &AppHandle, i: Item) {
    if let Err(e) = post(app, &i) {
        log(&format!("failed: {e}"));
        fallback(app, i);
    }
}

fn post(app: &AppHandle, i: &Item) -> windows::core::Result<()> {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let id = ID.get().ok_or_else(windows::core::Error::empty)?;
    // Two lines: the notification center shows no third one until it is unfolded.
    let head = if i.title.is_empty() { i.from.clone() } else { format!("{} · {}", i.from, i.title) };
    let texts = format!("<text>{}</text><text>{}</text>", escape(&head), escape(&i.text));
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(format!(
        "<toast><visual><binding template=\"ToastGeneric\">{texts}</binding></visual><audio src=\"ms-winsoundevent:Notification.IM\"/></toast>"
    )))?;
    let toast = ToastNotification::CreateToastNotification(&doc)?;
    let tag = SEQ.fetch_add(1, Ordering::Relaxed).to_string();
    toast.SetTag(&HSTRING::from(&tag))?;
    toast.SetGroup(&HSTRING::from(GROUP))?;
    let (a, key, t) = (app.clone(), i.key.clone(), tag.clone());
    toast.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, _| {
        forget(&t);
        clicked(&a, &key);
        Ok(())
    }))?;
    let (a, item, t) = (app.clone(), i.clone(), tag.clone());
    toast.Failed(&TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(move |_, e| {
        log(&format!("failed later: {:?}", e.as_ref().and_then(|e| e.ErrorCode().ok())));
        forget(&t);
        fallback(&a, item.clone());
        Ok(())
    }))?;
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(id)?;
    // Turned off for this app or altogether. Not known yet (an error) before the first one.
    if notifier.Setting().is_ok_and(|s| s != NotificationSetting::Enabled) {
        log("turned off in Windows");
        fallback(app, i.clone());
        return Ok(());
    }
    SHOWN.lock().unwrap().get_or_insert_default().insert(tag.clone(), (i.key.clone(), toast.clone()));
    if let Err(e) = notifier.Show(&toast) {
        forget(&tag);
        return Err(e);
    }
    log("posted");
    Ok(())
}

fn forget(tag: &str) {
    if let Some(m) = SHOWN.lock().unwrap().as_mut() {
        m.remove(tag);
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' | '\t' => out.push(c),
            // Not allowed in XML at all.
            c if (c as u32) < 0x20 || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

pub fn sweep(app: &AppHandle) {
    let shown: Vec<(String, String)> = SHOWN.lock().unwrap().iter().flatten().map(|(t, v)| (t.clone(), v.0.clone())).collect();
    let gone: Vec<String> = shown.iter().filter(|(_, k)| !unread(app, k)).map(|(t, _)| t.clone()).collect();
    log(&format!("{} shown, {} read", shown.len(), gone.len()));
    if gone.is_empty() {
        return;
    }
    let (Some(id), Ok(h)) = (ID.get(), ToastNotificationManager::History()) else { return };
    if crate::profile().is_some() {
        log(&format!("{:?} in the notification center", h.GetHistoryWithId(id).and_then(|l| l.Size()).ok()));
    }
    for t in gone {
        let _ = h.RemoveGroupedTagWithId(&HSTRING::from(&t), &HSTRING::from(GROUP), id);
        forget(&t);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes() {
        assert_eq!(super::escape("a<b>&\u{1}\n가"), "a&lt;b&gt;&amp;\n가");
    }
}
