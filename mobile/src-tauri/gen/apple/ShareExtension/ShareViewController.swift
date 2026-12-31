import UIKit
import UniformTypeIdentifiers

/// "PopupMessenger" on the share sheet. Puts what is shared in the folder this extension
/// has in common with the app, and opens the app, which asks where to send it
/// (mobile/plugin/ios, NativePlugin.takeLaunch; mobile/ui/app.js, shareTo).
///
///   share/<id>/<n>/<file name>   the files, in order
///   share/<id>/info.json         {text, failed}
///
/// The folder has another name until it is complete. An extension gets little memory, so
/// files are copied and never loaded.
class ShareViewController: UIViewController {
  static let group = "group.com.popupmessenger.mobile"

  private let label = UILabel()
  private let spinner = UIActivityIndicatorView(style: .medium)
  private let button = UIButton(type: .system)
  private var texts: [String] = []
  private var failed = 0

  override func viewDidLoad() {
    super.viewDidLoad()
    view.backgroundColor = UIColor.black.withAlphaComponent(0.25)
    let card = UIStackView(arrangedSubviews: [spinner, label, button])
    card.axis = .vertical
    card.spacing = 14
    card.alignment = .center
    card.isLayoutMarginsRelativeArrangement = true
    card.layoutMargins = UIEdgeInsets(top: 24, left: 24, bottom: 20, right: 24)
    card.backgroundColor = .secondarySystemGroupedBackground
    card.layer.cornerRadius = 22
    card.translatesAutoresizingMaskIntoConstraints = false
    label.text = "PopupMessenger로 보낼 준비를 하는 중…"
    label.numberOfLines = 0
    label.textAlignment = .center
    label.font = .preferredFont(forTextStyle: .subheadline)
    label.adjustsFontForContentSizeCategory = true
    button.setTitle("취소", for: .normal)
    button.addTarget(self, action: #selector(close), for: .touchUpInside)
    spinner.startAnimating()
    view.addSubview(card)
    NSLayoutConstraint.activate([
      card.centerXAnchor.constraint(equalTo: view.centerXAnchor),
      card.centerYAnchor.constraint(equalTo: view.centerYAnchor),
      card.widthAnchor.constraint(equalToConstant: 280),
    ])
    collect()
  }

  @objc private func close() {
    extensionContext?.completeRequest(returningItems: nil)
  }

  private func collect() {
    guard let shared = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: Self.group) else {
      return finish("공유 저장 공간을 열 수 없습니다. 앱을 다시 설치해 보세요.")
    }
    let id = UUID().uuidString
    let base = shared.appendingPathComponent("share", isDirectory: true)
    let part = base.appendingPathComponent(".\(id)", isDirectory: true)
    do { try FileManager.default.createDirectory(at: part, withIntermediateDirectories: true) } catch {
      return finish("공유할 내용을 저장할 수 없습니다. 저장 공간을 확인하세요.")
    }
    let items = (extensionContext?.inputItems ?? []).compactMap { $0 as? NSExtensionItem }
    let providers = items.flatMap { $0.attachments ?? [] }
    let all = DispatchGroup()
    for (n, p) in providers.enumerated() {
      all.enter()
      take(p, into: part.appendingPathComponent(String(n), isDirectory: true)) { all.leave() }
    }
    all.notify(queue: .main) {
      // Some apps only fill in the text of the item itself.
      if providers.isEmpty { self.texts = items.compactMap { $0.attributedContentText?.string }.filter { !$0.isEmpty } }
      let info: [String: Any] = ["text": self.texts.joined(separator: "\n"), "failed": self.failed]
      do {
        try JSONSerialization.data(withJSONObject: info).write(to: part.appendingPathComponent("info.json"))
        try FileManager.default.moveItem(at: part, to: base.appendingPathComponent(id, isDirectory: true))
      } catch {
        try? FileManager.default.removeItem(at: part)
        return self.finish("공유할 내용을 저장할 수 없습니다. 저장 공간을 확인하세요.")
      }
      self.openApp()
    }
  }

  /// One shared thing: a web address and plain text become text, the rest files.
  private func take(_ p: NSItemProvider, into dir: URL, done: @escaping () -> Void) {
    let isFile = p.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
    let text = [UTType.url, UTType.plainText].first { !isFile && p.hasItemConformingToTypeIdentifier($0.identifier) }
    if let type = text, p.suggestedName == nil || type == .url {
      p.loadItem(forTypeIdentifier: type.identifier) { item, _ in
        let s = (item as? URL)?.absoluteString ?? (item as? String) ?? (item as? Data).flatMap { String(data: $0, encoding: .utf8) }
        DispatchQueue.main.async {
          if let s = s, !s.isEmpty { self.texts.append(s) } else { self.failed += 1 }
          done()
        }
      }
      return
    }
    let count = { (ok: Bool) in
      DispatchQueue.main.async {
        if !ok { self.failed += 1 }
        done()
      }
    }
    let type = p.registeredTypeIdentifiers.first { $0 != UTType.fileURL.identifier && UTType($0)?.conforms(to: .data) != false }
    guard let type = type else {
      guard isFile else { return count(false) }
      p.loadItem(forTypeIdentifier: UTType.fileURL.identifier) { item, _ in
        let url = (item as? URL) ?? (item as? Data).flatMap { URL(dataRepresentation: $0, relativeTo: nil) }
        count(url.map { self.copy($0, p, into: dir) } ?? false)
      }
      return
    }
    // The file is only there during this call.
    p.loadFileRepresentation(forTypeIdentifier: type) { url, _ in count(url.map { self.copy($0, p, into: dir) } ?? false) }
  }

  private func copy(_ url: URL, _ p: NSItemProvider, into dir: URL) -> Bool {
    let scoped = url.startAccessingSecurityScopedResource()
    defer { if scoped { url.stopAccessingSecurityScopedResource() } }
    var folder: ObjCBool = false
    guard FileManager.default.fileExists(atPath: url.path, isDirectory: &folder), !folder.boolValue else { return false }
    // The copy iOS makes may have a made-up name.
    var name = url.lastPathComponent
    if let s = p.suggestedName?.replacingOccurrences(of: "/", with: "_"), !s.isEmpty {
      let ext = url.pathExtension
      name = ext.isEmpty || s.lowercased().hasSuffix(".\(ext.lowercased())") ? s : "\(s).\(ext)"
    }
    do {
      try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
      try FileManager.default.copyItem(at: url, to: dir.appendingPathComponent(name))
      return true
    } catch { return false }
  }

  /// Extensions have no call for this; the application is up the responder chain. Where
  /// iOS does not allow it, what is shared waits until the app is opened by hand.
  private func openApp() {
    let url = URL(string: "popupmessenger://share")!
    var r: UIResponder? = self
    while let x = r {
      if let app = x as? UIApplication {
        app.open(url, options: [:]) { ok in ok ? self.close() : self.finish(nil) }
        return
      }
      r = x.next
    }
    finish(nil)
  }

  private func finish(_ error: String?) {
    spinner.stopAnimating()
    label.text = error ?? "준비했습니다. PopupMessenger를 열면 받는 사람을 고를 수 있습니다."
    button.setTitle("확인", for: .normal)
  }
}
