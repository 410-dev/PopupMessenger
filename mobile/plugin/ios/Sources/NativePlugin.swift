import Foundation
import SwiftRs
import Tauri
import UIKit
import Photos
import UserNotifications
import WebKit

struct PathArgs: Decodable {
  let path: String
}

struct PathsArgs: Decodable {
  let paths: [String]
}

struct KeepRunningArgs: Decodable {
  let on: Bool
}

struct AppearanceArgs: Decodable {
  let mode: String
}

class NativePlugin: Plugin, UIDocumentInteractionControllerDelegate, UNUserNotificationCenterDelegate {
  // Kept alive while its preview is on screen.
  private var doc: UIDocumentInteractionController?

  // The page lays itself out edge to edge with CSS env(safe-area-inset-*). Left on
  // .automatic, the scroll view also insets by the safe area, so the page ended
  // above the home indicator and the strip below it showed the white native view.
  override func load(webview: WKWebView) {
    webview.scrollView.contentInsetAdjustmentBehavior = .never
    page = webview
    DispatchQueue.main.async { self.hookAppDelegate() }
    // Shared while the app could not be opened from there.
    NotificationCenter.default.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
      if self?.waiting().isEmpty == false { self?.tellPage() }
    }
  }

  // MARK: opened by another app, push

  private weak var page: WKWebView?
  private var sharedFiles: [String] = []
  private var tapped: JsonObject?
  private var tokenWaiters: [(String) -> Void] = []

  /// The app delegate is Tauri's; the messages it does not pass on are taken here.
  private func hookAppDelegate() {
    guard let delegate = UIApplication.shared.delegate, let cls: AnyClass = object_getClass(delegate) else { return }

    hookSceneDelegate()
    (try? FileManager.default.contentsOfDirectory(at: inbox, includingPropertiesForKeys: nil))?.forEach(copyIn)

    let got: @convention(block) (AnyObject, UIApplication, NSData) -> Void = { [weak self] _, _, token in
      self?.answerToken((token as Data).map { String(format: "%02x", $0) }.joined())
    }
    class_replaceMethod(cls, NSSelectorFromString("application:didRegisterForRemoteNotificationsWithDeviceToken:"), imp_implementationWithBlock(got), "v@:@@")
    let failed: @convention(block) (AnyObject, UIApplication, NSError) -> Void = { [weak self] _, _, _ in self?.answerToken("") }
    class_replaceMethod(cls, NSSelectorFromString("application:didFailToRegisterForRemoteNotificationsWithError:"), imp_implementationWithBlock(failed), "v@:@@")
    if pushEnabled { UNUserNotificationCenter.current().delegate = self }
  }

  /// "Open in PopupMessenger" on the share sheet. The file may be someone's original,
  /// readable only during this call: copy it. A file that starts the app arrives before
  /// this is in place, and nobody passes it on; its copy waits in the inbox.
  private func hookSceneDelegate() {
    guard let cls: AnyClass = UIApplication.shared.connectedScenes.compactMap({ $0.delegate }).first.flatMap({ object_getClass($0) }) else { return }
    let sel = NSSelectorFromString("scene:openURLContexts:")
    let original = class_getInstanceMethod(cls, sel).map { method_getImplementation($0) }
    let open: @convention(block) (AnyObject, UIScene, NSSet) -> Void = { [weak self] me, scene, contexts in
      let urls = contexts.compactMap { ($0 as? UIOpenURLContext)?.url }
      if !urls.isEmpty && urls.allSatisfy({ $0.isFileURL }) {
        urls.forEach { self?.copyIn($0) }
      } else if urls.contains(where: { $0.scheme == "popupmessenger" }) {
        self?.tellPage()
      } else if let original = original {
        typealias Open = @convention(c) (AnyObject, Selector, UIScene, NSSet) -> Void
        unsafeBitCast(original, to: Open.self)(me, sel, scene, contexts)
      }
    }
    class_replaceMethod(cls, sel, imp_implementationWithBlock(open), "v@:@@")
  }

  /// iOS puts its copies of shared files here.
  private var inbox: URL {
    FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("Inbox")
  }

  private func copyIn(_ url: URL) {
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("incoming/" + UUID().uuidString)
    let to = dir.appendingPathComponent(url.lastPathComponent)
    do {
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
      try FileManager.default.copyItem(at: url, to: to)
      sharedFiles.append(to.path)
      // iOS's own copy is not needed any more.
      if url.resolvingSymlinksInPath().path.hasPrefix(inbox.resolvingSymlinksInPath().path + "/") { try? FileManager.default.removeItem(at: url) }
      tellPage()
    } catch {
      NSLog("PopupMessenger: cannot read the shared file: \(error)")
    }
  }

  /// What the share extension left (gen/apple/ShareExtension), the oldest first.
  private func waiting() -> [URL] {
    guard let shared = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: "group.com.popupmessenger.mobile") else { return [] }
    let key = URLResourceKey.creationDateKey
    let all = (try? FileManager.default.contentsOfDirectory(at: shared.appendingPathComponent("share"), includingPropertiesForKeys: [key], options: .skipsHiddenFiles)) ?? []
    let made = { (u: URL) in (try? u.resourceValues(forKeys: [key]))?.creationDate ?? .distantPast }
    return all.sorted { made($0) < made($1) }
  }

  /// Moves it here: (files, text, files that could not be read).
  private func takeShared() -> ([String], String, Int) {
    let fm = FileManager.default
    var files: [String] = [], texts: [String] = [], failed = 0
    for dir in waiting() {
      let info = (try? Data(contentsOf: dir.appendingPathComponent("info.json"))).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
      if let t = info?["text"] as? String, !t.isEmpty { texts.append(t) }
      failed += info?["failed"] as? Int ?? 0
      let to = fm.temporaryDirectory.appendingPathComponent("incoming/" + UUID().uuidString)
      do {
        try fm.createDirectory(at: to.deletingLastPathComponent(), withIntermediateDirectories: true)
        try fm.moveItem(at: dir, to: to)
      } catch {
        NSLog("PopupMessenger: cannot take what was shared: \(error)")
        failed += 1
        try? fm.removeItem(at: dir)
        continue
      }
      let folders = ((try? fm.contentsOfDirectory(atPath: to.path)) ?? []).compactMap(Int.init).sorted()
      for n in folders {
        let d = to.appendingPathComponent(String(n))
        files += ((try? fm.contentsOfDirectory(at: d, includingPropertiesForKeys: nil)) ?? []).map(\.path)
      }
    }
    return (files, texts.joined(separator: "\n"), failed)
  }

  private func tellPage() {
    page?.evaluateJavaScript("window.__pmLaunch && window.__pmLaunch()", completionHandler: nil)
  }

  @objc public func takeLaunch(_ invoke: Invoke) throws {
    DispatchQueue.main.async {
      let (files, text, failed) = self.takeShared()
      var out: JsonObject = ["files": self.sharedFiles + files, "text": text, "failed": failed]
      if let t = self.tapped { out["open"] = t }
      self.sharedFiles = []
      self.tapped = nil
      invoke.resolve(out)
    }
  }

  @objc public func openUrl(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(PathArgs.self)
    guard let url = URL(string: args.path), ["http", "https"].contains(url.scheme ?? "") else {
      invoke.reject("열 수 없는 주소입니다")
      return
    }
    DispatchQueue.main.async { UIApplication.shared.open(url) { ok in ok ? invoke.resolve() : invoke.reject("브라우저를 열 수 없습니다") } }
  }

  /// `PMPushEnabled` in Info.plist: set it once the app is signed with a developer
  /// account and has the push entitlement (mobile/README.md).
  private var pushEnabled: Bool { Bundle.main.object(forInfoDictionaryKey: "PMPushEnabled") as? Bool ?? false }

  @objc public func pushToken(_ invoke: Invoke) throws {
    guard pushEnabled else {
      invoke.resolve(["platform": "apns", "token": ""])
      return
    }
    UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge]) { allowed, _ in
      DispatchQueue.main.async {
        guard allowed else {
          invoke.resolve(["platform": "apns", "token": ""])
          return
        }
        self.tokenWaiters.append { invoke.resolve(["platform": "apns", "token": $0]) }
        UIApplication.shared.registerForRemoteNotifications()
      }
    }
  }

  private func answerToken(_ token: String) {
    let waiting = tokenWaiters
    tokenWaiters = []
    waiting.forEach { $0(token) }
  }

  /// A tapped notification: the page opens what it is about.
  func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse, withCompletionHandler done: @escaping () -> Void) {
    let info = response.notification.request.content.userInfo
    let text = { (k: String) in info[k] as? String ?? "" }
    tapped = ["kind": text("kind"), "tenancy": text("tenancy"), "room": text("room")]
    tellPage()
    done()
  }

  private func fileURL(_ invoke: Invoke) -> URL? {
    guard let args = try? invoke.parseArgs(PathArgs.self) else {
      invoke.reject("잘못된 요청")
      return nil
    }
    let url = URL(fileURLWithPath: args.path)
    if !FileManager.default.fileExists(atPath: url.path) {
      invoke.reject("파일이 없습니다")
      return nil
    }
    return url
  }

  /// Anchors popovers on iPad, where a sheet without an anchor crashes.
  private func anchor(_ vc: UIViewController, in host: UIViewController) {
    if let pop = vc.popoverPresentationController {
      pop.sourceView = host.view
      pop.sourceRect = CGRect(x: host.view.bounds.midX, y: host.view.bounds.midY, width: 0, height: 0)
      pop.permittedArrowDirections = []
    }
  }

  @objc public func open(_ invoke: Invoke) throws {
    guard let url = fileURL(invoke) else { return }
    DispatchQueue.main.async {
      guard let host = self.manager.viewController else {
        invoke.reject("화면을 찾을 수 없습니다")
        return
      }
      let d = UIDocumentInteractionController(url: url)
      d.delegate = self
      self.doc = d
      // Quick Look first; files it cannot show get the "open in" menu.
      if !d.presentPreview(animated: true) {
        if !d.presentOptionsMenu(from: host.view.bounds, in: host.view, animated: true) {
          invoke.reject("이 파일을 열 수 있는 앱이 없습니다. 공유를 사용하세요")
          return
        }
      }
      invoke.resolve()
    }
  }

  func documentInteractionControllerViewControllerForPreview(_ controller: UIDocumentInteractionController) -> UIViewController {
    return manager.viewController ?? UIViewController()
  }

  func documentInteractionControllerDidEndPreview(_ controller: UIDocumentInteractionController) {
    doc = nil
  }

  @objc public func share(_ invoke: Invoke) throws {
    guard let url = fileURL(invoke) else { return }
    DispatchQueue.main.async {
      guard let host = self.manager.viewController else {
        invoke.reject("화면을 찾을 수 없습니다")
        return
      }
      let sheet = UIActivityViewController(activityItems: [url], applicationActivities: nil)
      self.anchor(sheet, in: host)
      host.present(sheet, animated: true)
      invoke.resolve()
    }
  }

  /// Adds pictures to the photo library.
  @objc public func savePictures(_ invoke: Invoke) throws {
    let urls = try invoke.parseArgs(PathsArgs.self).paths.map { URL(fileURLWithPath: $0) }
    PHPhotoLibrary.requestAuthorization(for: .addOnly) { status in
      guard status == .authorized || status == .limited else {
        invoke.reject("사진 앱에 저장할 수 없습니다. 설정 > PopupMessenger > 사진에서 추가를 허용하세요")
        return
      }
      PHPhotoLibrary.shared().performChanges({
        for url in urls { PHAssetCreationRequest.forAsset().addResource(with: .photo, fileURL: url, options: nil) }
      }) { ok, error in
        if ok { invoke.resolve() } else { invoke.reject(error?.localizedDescription ?? "저장하지 못했습니다") }
      }
    }
  }

  /// "Save to Files": the user picks the folder.
  @objc public func save(_ invoke: Invoke) throws {
    guard let url = fileURL(invoke) else { return }
    DispatchQueue.main.async {
      guard let host = self.manager.viewController else {
        invoke.reject("화면을 찾을 수 없습니다")
        return
      }
      let picker = UIDocumentPickerViewController(forExporting: [url], asCopy: true)
      self.anchor(picker, in: host)
      host.present(picker, animated: true)
      invoke.resolve(["saved": ""])
    }
  }

  // Background time held while the relay connection signs off (see keepRunning).
  private var task: UIBackgroundTaskIdentifier = .invalid

  /// iOS freezes an app as soon as it leaves the screen, which would leave the relay
  /// connection open and the device looking online. The app asks for a few seconds
  /// of background time while connected and gives it back once it has logged off.
  @objc public func keepRunning(_ invoke: Invoke) throws {
    let args = try invoke.parseArgs(KeepRunningArgs.self)
    DispatchQueue.main.async {
      if args.on {
        if self.task == .invalid {
          self.task = UIApplication.shared.beginBackgroundTask(withName: "relay-logout") { self.endTask() }
        }
      } else {
        self.endTask()
      }
      invoke.resolve()
    }
  }

  private func endTask() {
    if task != .invalid {
      UIApplication.shared.endBackgroundTask(task)
      task = .invalid
    }
  }

  /// The status bar and the keyboard follow the page's theme.
  @objc public func appearance(_ invoke: Invoke) throws {
    let mode = try invoke.parseArgs(AppearanceArgs.self).mode
    DispatchQueue.main.async {
      self.page?.window?.overrideUserInterfaceStyle = mode == "dark" ? .dark : mode == "light" ? .light : .unspecified
      invoke.resolve()
    }
  }

  @objc public func haptic(_ invoke: Invoke) throws {
    DispatchQueue.main.async {
      UINotificationFeedbackGenerator().notificationOccurred(.success)
      invoke.resolve()
    }
  }
}

@_cdecl("init_plugin_pm_native")
func initPlugin() -> Plugin {
  return NativePlugin()
}
