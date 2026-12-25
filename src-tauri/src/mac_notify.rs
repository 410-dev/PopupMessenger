//! macOS: "someone wrote" through the notification center (UserNotifications).
//!
//! Local notifications, posted by the running app: no push service and no developer
//! account involved. Without the permission the corner window (ui::open_toast) is used.
//! A notification's thread identifier is its room, as the JSON array [conn, room].

use crate::ui;
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::*;
use serde_json::{json, Value};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tauri::AppHandle;

struct Ivars {
    app: AppHandle,
    started: Instant,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Delegate does not implement Drop.
    #[unsafe(super(NSObject))]
    #[ivars = Ivars]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Also while the app is in front: whether the room is being looked at was
        /// checked before posting.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(&self, _c: &UNUserNotificationCenter, _n: &UNNotification, done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>) {
            done.call((UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(&self, _c: &UNUserNotificationCenter, r: &UNNotificationResponse, done: &block2::DynBlock<dyn Fn()>) {
            if let Some((conn, room)) = room_of(&r.notification()) {
                log("clicked");
                let Ivars { app, started } = self.ivars();
                let app = app.clone();
                // Clicking may have started the app: its page has to load first.
                let wait = Duration::from_secs(3).saturating_sub(started.elapsed());
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(wait).await;
                    let _ = app.clone().run_on_main_thread(move || ui::open_main(&app, "chat", json!({ "conn": conn, "room": room })));
                });
            }
            done.call(());
        }
    }
);

/// None outside an app bundle (`cargo run`), where the framework raises an exception.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

fn room_of(n: &UNNotification) -> Option<(String, String)> {
    serde_json::from_str(&n.request().content().threadIdentifier().to_string()).ok()
}

fn log(what: &str) {
    if crate::profile().is_some() {
        eprintln!("notify: {what}");
    }
}

/// Before the app has finished launching, so that a click which started it arrives.
pub fn start(app: &AppHandle) {
    let Some(center) = center() else { return };
    let d = Delegate::alloc().set_ivars(Ivars { app: app.clone(), started: Instant::now() });
    let d: Retained<Delegate> = unsafe { msg_send![super(d), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    // The center only keeps a weak reference; this one is for the life of the app.
    std::mem::forget(d);
    // Asks the first time only.
    let asked = RcBlock::new(|ok: Bool, e: *mut NSError| {
        let e = unsafe { e.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
        log(&format!("allowed={} {e}", ok.as_bool()));
    });
    center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound, &asked);
    if crate::profile().is_some() && std::env::var_os("POPUPMESSENGER_NOTIFY_TEST").is_some() {
        test(app.clone());
    }
}

/// `view`: what the corner window would show ({conn, room, title, from, text}).
pub fn show(app: &AppHandle, view: Value) {
    let Some(center) = center() else { return ui::open_toast(app, view) };
    let app = app.clone();
    let checked = RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
        let status = unsafe { s.as_ref() }.authorizationStatus();
        if status == UNAuthorizationStatus::Authorized || status == UNAuthorizationStatus::Provisional {
            post(&app, &view);
        } else {
            log("not allowed, corner window instead");
            ui::open_toast(&app, view.clone());
        }
    });
    center.getNotificationSettingsWithCompletionHandler(&checked);
}

fn post(app: &AppHandle, view: &Value) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let s = |k: &str| NSString::from_str(view[k].as_str().unwrap_or(""));
    let c = UNMutableNotificationContent::new();
    c.setTitle(&s("from"));
    c.setSubtitle(&s("title"));
    c.setBody(&s("text"));
    c.setSound(Some(&UNNotificationSound::defaultSound()));
    c.setThreadIdentifier(&NSString::from_str(&json!([view["conn"], view["room"]]).to_string()));
    let id = format!("{}-{}", crate::state::now_ms(), SEQ.fetch_add(1, Ordering::Relaxed));
    let r = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &c, None);
    let (app, view) = (app.clone(), view.clone());
    let added = RcBlock::new(move |e: *mut NSError| match unsafe { e.as_ref() } {
        None => log("posted"),
        Some(e) => {
            log(&format!("failed: {}", e.localizedDescription()));
            ui::open_toast(&app, view.clone());
        }
    });
    UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&r, Some(&added));
}

/// Takes the notifications of rooms read meanwhile (here or on another device) or
/// deleted out of the notification center.
pub fn sweep(app: &AppHandle) {
    let Some(center) = center() else { return };
    let app = app.clone();
    let listed = RcBlock::new(move |all: NonNull<NSArray<UNNotification>>| {
        let all = unsafe { all.as_ref() };
        let gone: Vec<_> = all
            .iter()
            .filter(|n| room_of(n).is_some_and(|(conn, room)| !crate::chat_host::has_unread(&app, &conn, &room)))
            .map(|n| n.request().identifier())
            .collect();
        log(&format!("{} in the center, {} read", all.count(), gone.len()));
        if !gone.is_empty() {
            UNUserNotificationCenter::currentNotificationCenter().removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&gone));
        }
    });
    center.getDeliveredNotificationsWithCompletionHandler(&listed);
}

/// POPUPMESSENGER_NOTIFY_TEST, in a test profile: a few notifications, then what is left of them.
fn test(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        for i in 1..=6 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            show(&app, json!({ "v": "toast", "conn": "lan", "room": "testroom", "from": "김철수", "title": "배포 준비", "text": format!("알림 시험 {i}") }));
        }
        // "hold": they stay, to be clicked.
        if std::env::var("POPUPMESSENGER_NOTIFY_TEST").is_ok_and(|v| v == "hold") {
            return;
        }
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_secs(10)).await;
            sweep(&app);
        }
    });
}
