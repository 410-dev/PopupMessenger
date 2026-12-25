//! macOS: the notification center (UserNotifications).
//!
//! Local notifications, posted by the running app: no push service and no developer
//! account involved. A notification's thread identifier is its key.

use super::{clicked, fallback, log, unread, Item};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::*;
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
            let key = key_of(&r.notification());
            let Ivars { app, started } = self.ivars();
            let app = app.clone();
            // Clicking may have started the app: its page has to load first.
            let wait = Duration::from_secs(3).saturating_sub(started.elapsed());
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(wait).await;
                clicked(&app, &key);
            });
            done.call(());
        }
    }
);

/// None outside an app bundle (`cargo run`), where the framework raises an exception.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

fn key_of(n: &UNNotification) -> String {
    n.request().content().threadIdentifier().to_string()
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
}

pub fn show(app: &AppHandle, item: Item) {
    let Some(center) = center() else { return fallback(app, item) };
    let app = app.clone();
    let checked = RcBlock::new(move |s: NonNull<UNNotificationSettings>| {
        let status = unsafe { s.as_ref() }.authorizationStatus();
        if status == UNAuthorizationStatus::Authorized || status == UNAuthorizationStatus::Provisional {
            post(&app, &item);
        } else {
            log("not allowed");
            fallback(&app, item.clone());
        }
    });
    center.getNotificationSettingsWithCompletionHandler(&checked);
}

fn post(app: &AppHandle, item: &Item) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let c = UNMutableNotificationContent::new();
    c.setTitle(&NSString::from_str(&item.from));
    c.setSubtitle(&NSString::from_str(&item.title));
    c.setBody(&NSString::from_str(&item.text));
    c.setSound(Some(&UNNotificationSound::defaultSound()));
    c.setThreadIdentifier(&NSString::from_str(&item.key));
    let id = format!("{}-{}", crate::state::now_ms(), SEQ.fetch_add(1, Ordering::Relaxed));
    let r = UNNotificationRequest::requestWithIdentifier_content_trigger(&NSString::from_str(&id), &c, None);
    let (app, item) = (app.clone(), item.clone());
    let added = RcBlock::new(move |e: *mut NSError| match unsafe { e.as_ref() } {
        None => log("posted"),
        Some(e) => {
            log(&format!("failed: {}", e.localizedDescription()));
            fallback(&app, item.clone());
        }
    });
    UNUserNotificationCenter::currentNotificationCenter().addNotificationRequest_withCompletionHandler(&r, Some(&added));
}

pub fn sweep(app: &AppHandle) {
    let Some(center) = center() else { return };
    let app = app.clone();
    let listed = RcBlock::new(move |all: NonNull<NSArray<UNNotification>>| {
        let all = unsafe { all.as_ref() };
        let gone: Vec<_> = all
            .iter()
            .filter(|n| !unread(&app, &key_of(n)))
            .map(|n| n.request().identifier())
            .collect();
        log(&format!("{} in the center, {} read", all.count(), gone.len()));
        if !gone.is_empty() {
            UNUserNotificationCenter::currentNotificationCenter().removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(&gone));
        }
    });
    center.getDeliveredNotificationsWithCompletionHandler(&listed);
}
