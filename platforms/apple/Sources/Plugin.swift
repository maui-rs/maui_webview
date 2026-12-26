import Foundation
import WebKit

typealias Completion = @convention(c) (UInt64, UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> Void
enum Failure: LocalizedError {
  case message(String)
  var errorDescription: String? {
    switch self {
    case .message(let value): return value
    }
  }
}

@_cdecl("maui_maui_webview_invoke")
func invoke(_ id: UInt64, _ input: UnsafePointer<CChar>, _ finish: @escaping Completion) {
  let data = Data(String(cString: input).utf8)
  let reply: (Any?, Error?) -> Void = { result, error in
    do {
      if let error = error { throw error }
      let encoded = try JSONSerialization.data(
        withJSONObject: result ?? NSNull(), options: [.fragmentsAllowed])
      String(decoding: encoded, as: UTF8.self).withCString { finish(id, $0, nil) }
    } catch {
      error.localizedDescription.withCString { finish(id, nil, $0) }
    }
  }
  do {
    guard let args = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
      throw Failure.message("Invalid plugin arguments")
    }
    try handle(args, reply)
  } catch { reply(nil, error) }
}

#if os(iOS)
  import UIKit
#else
  import AppKit
#endif

private typealias Reply = (Any?, Error?) -> Void
private var sessions: [Int: Browser] = [:]

private func origin(_ url: URL?) -> String {
  guard let url = url, let scheme = url.scheme, let host = url.host else { return "" }
  var result = scheme + "://" + host
  if let port = url.port, port != (scheme == "https" ? 443 : 80) { result += ":" + String(port) }
  return result
}
private func replaceScripts(_ target: WKUserContentController, _ r: [String: Any]) {
  target.removeAllUserScripts()
  guard r["javascript"] as? Bool == true else { return }
  for (key, time) in [
    ("start", WKUserScriptInjectionTime.atDocumentStart), ("end", .atDocumentEnd),
  ] {
    if let source = r[key] as? String, !source.isEmpty {
      target.addUserScript(
        WKUserScript(source: source, injectionTime: time, forMainFrameOnly: true))
    }
  }
  for script in r["scripts"] as? [[String: Any]] ?? [] {
    guard let name = script["world"] as? String, let source = script["source"] as? String else {
      continue
    }
    let time: WKUserScriptInjectionTime =
      script["atStart"] as? Bool == true ? .atDocumentStart : .atDocumentEnd
    target.addUserScript(
      WKUserScript(
        source: source, injectionTime: time, forMainFrameOnly: true,
        in: .world(name: name)))
  }
}
private final class Resources: NSObject, WKURLSchemeHandler {
  let items: [String: [String: String]]
  let schemes: Set<String>
  private var active = [String: WKURLSchemeTask]()
  weak var owner: Browser?
  init(_ items: [String: [String: String]], _ names: [String]) {
    self.items = items
    self.schemes = Set(names)
  }
  func allows(_ url: URL) -> Bool {
    return items[url.absoluteString] != nil
      || (schemes.contains(url.scheme ?? "") && url.host == "local" && url.user == nil
        && url.password == nil && url.port == nil)
  }
  private func finish(_ task: WKURLSchemeTask, _ item: [String: String]?) {
    guard let url = task.request.url, let mime = item?["mime"], let body = item?["body"],
      let data = Data(base64Encoded: body)
    else {
      task.didFailWithError(URLError(.resourceUnavailable))
      return
    }
    task.didReceive(
      URLResponse(
        url: url, mimeType: mime, expectedContentLength: data.count, textEncodingName: nil))
    task.didReceive(data)
    task.didFinish()
  }
  func complete(_ token: String, _ item: [String: String]?) throws {
    guard let task = active.removeValue(forKey: token) else {
      throw Failure.message("Resource request expired")
    }
    finish(task, item)
  }
  func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
    guard let url = task.request.url, allows(url) else {
      finish(task, nil)
      return
    }
    if let item = items[url.absoluteString] {
      finish(task, item)
      return
    }
    guard let owner, active.count < 32 else {
      finish(task, nil)
      return
    }
    let token = UUID().uuidString
    active[token] = task
    var info: [String: Any] = [
      "token": token, "url": url.absoluteString, "method": task.request.httpMethod ?? "GET",
      "headers": task.request.allHTTPHeaderFields ?? [:],
    ]
    if let body = task.request.httpBody { info["body"] = body.base64EncodedString() }
    owner.push("resource", info)
    DispatchQueue.main.asyncAfter(deadline: .now() + 15) { [weak self] in
      try? self?.complete(token, nil)
    }
  }
  func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {
    if let token = active.first(where: { $0.value === task })?.key {
      active.removeValue(forKey: token)
    }
  }
  func close() {
    let requests = active
    active.removeAll()
    for task in requests.values { finish(task, nil) }
  }
}

private final class Browser: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler,
  WKDownloadDelegate
{
  let web: WKWebView
  var observers: [NSKeyValueObservation] = []
  var events: [[String: Any]] = []
  var waiting: [Reply] = []
  let origins: [String]
  let trusted: [String]
  var popup: Bool
  let dialogs: Bool
  let interceptFiles: Bool
  let capture: Bool
  let resources: Resources
  let blocked: [String]
  private var decisions: [String: (Any?) -> Void] = [:]
  private var snapshots: [Int: Any] = [:]
  private var rules: Task<WKContentRuleList, Error>?
  private var filtering = false
  private var disposed = false
  private var suspended = false
  let downloadDirectory: URL?
  private var downloads: [WKDownload: (path: String, observer: NSKeyValueObservation)] = [:]
  init(_ r: [String: Any]) {
    let config = WKWebViewConfiguration()
    dialogs = r["interceptDialogs"] as? Bool ?? false
    interceptFiles = r["interceptFiles"] as? Bool ?? false
    capture = r["requestPermissions"] as? Bool ?? false
    resources = Resources(
      r["resources"] as? [String: [String: String]] ?? [:], r["customSchemes"] as? [String] ?? [])
    blocked = r["blockedPrefixes"] as? [String] ?? []
    for scheme in resources.schemes.union(
      resources.items.keys.compactMap({ URL(string: $0)?.scheme }))
    {
      config.setURLSchemeHandler(resources, forURLScheme: scheme)
    }
    let js = r["javascript"] as? Bool ?? true
    config.defaultWebpagePreferences.allowsContentJavaScript = js
    if r["incognito"] as? Bool == true { config.websiteDataStore = .nonPersistent() }
    config.mediaTypesRequiringUserActionForPlayback =
      (r["mediaRequiresGesture"] as? Bool == false) ? [] : .all
    origins = r["navigationOrigins"] as? [String] ?? []
    trusted = r["messageOrigins"] as? [String] ?? []
    popup = r["allowPopups"] as? Bool ?? false
    downloadDirectory = (r["downloadDirectory"] as? String).map {
      URL(fileURLWithPath: $0, isDirectory: true)
    }
    replaceScripts(config.userContentController, r)
    web = WKWebView(frame: .zero, configuration: config)
    super.init()
    resources.owner = self
    if !trusted.isEmpty { config.userContentController.add(self, name: "maui") }
    if !blocked.isEmpty {
      let filters = blocked.map { value -> [String: Any] in
        let pattern = "^" + NSRegularExpression.escapedPattern(for: value)
        return [
          "trigger": ["url-filter": pattern, "url-filter-is-case-sensitive": true] as [String: Any],
          "action": ["type": "block"],
        ]
      }
      rules = Task { @MainActor in
        let id = UUID().uuidString
        let json = try JSONSerialization.data(withJSONObject: filters)
        let store = WKContentRuleListStore.default()!
        let list = try await store.compileContentRuleList(
          forIdentifier: id, encodedContentRuleList: String(decoding: json, as: UTF8.self))
        try? await store.removeContentRuleList(forIdentifier: id)
        guard let list else { throw Failure.message("Could not enable content rules") }
        return list
      }
    }
    web.navigationDelegate = self
    web.uiDelegate = self
    web.customUserAgent = r["userAgent"] as? String
    if let c = r["background"] as? [CGFloat], c.count == 4 {
      #if os(iOS)
        web.underPageBackgroundColor = UIColor(
          red: c[0] / 255, green: c[1] / 255, blue: c[2] / 255, alpha: c[3] / 255)
      #else
        web.underPageBackgroundColor = NSColor(
          red: c[0] / 255, green: c[1] / 255, blue: c[2] / 255, alpha: c[3] / 255)
      #endif
    }
    web.allowsBackForwardNavigationGestures = true
    #if os(iOS)
      web.scrollView.pinchGestureRecognizer?.isEnabled = r["enableZoom"] as? Bool ?? true
    #else
      web.allowsMagnification = r["enableZoom"] as? Bool ?? true
    #endif
    observers = [
      web.observe(\.estimatedProgress, options: [.new]) { [weak self] w, _ in
        self?.push("progress", w.estimatedProgress)
      },
      web.observe(\.title, options: [.new]) { [weak self] w, _ in self?.push("title", w.title ?? "")
      },
      web.observe(\.url, options: [.new]) { [weak self] w, _ in
        self?.push("url", w.url?.absoluteString ?? "")
      },
    ]
  }
  func close() {
    disposed = true
    cancelDecisions()
    snapshots.removeAll()
    resources.close()
    web.stopLoading()
    for download in downloads.keys {
      download.delegate = nil
      download.cancel { _ in }
    }
    downloads.removeAll()
    web.navigationDelegate = nil
    web.uiDelegate = nil
    web.configuration.userContentController.removeScriptMessageHandler(forName: "maui")
    observers.removeAll()
    #if os(iOS)
      web.removeFromSuperview()
    #endif
    for reply in waiting { reply(nil, Failure.message("WebView closed")) }
    waiting.removeAll()
  }
  func push(_ kind: String, _ data: Any) {
    let event: [String: Any] = ["kind": kind, "data": data]
    if !waiting.isEmpty {
      waiting.removeFirst()(event, nil)
    } else {
      if events.count >= 128 { events.removeFirst() }
      events.append(event)
    }
  }
  func userContentController(
    _ controller: WKUserContentController, didReceive message: WKScriptMessage
  ) {
    guard message.frameInfo.isMainFrame, trusted.contains(origin(message.frameInfo.request.url)),
      let text = message.body as? String, text.utf8.count <= 1_048_576,
      let data = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any],
      let kind = data["kind"] as? String, ["message", "console"].contains(kind)
    else { return }
    push(kind, data["data"] ?? NSNull())
  }
  func webView(
    _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
    decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
  ) {
    let url = action.request.url
    let value = url?.absoluteString ?? ""
    let allowed =
      value == "about:blank" || url.map(resources.allows) == true
      || (["http", "https"].contains(url?.scheme ?? "")
        && !blocked.contains(where: { value.hasPrefix($0) })
        && (origins.isEmpty || origins.contains(origin(url))))
    if action.targetFrame?.isMainFrame != false && !allowed {
      push("blocked", value)
      decisionHandler(.cancel)
      return
    }
    if action.shouldPerformDownload {
      push("download", value)
      decisionHandler(allowed && downloadDirectory != nil ? .download : .cancel)
      return
    }
    if action.targetFrame == nil {
      push("popup", value)
      if popup { webView.load(action.request) }
      decisionHandler(.cancel)
      return
    }
    decisionHandler(.allow)
  }
  func webView(
    _ webView: WKWebView, decidePolicyFor response: WKNavigationResponse,
    decisionHandler: @escaping (WKNavigationResponsePolicy) -> Void
  ) {
    let url = response.response.url
    let disposition =
      (response.response as? HTTPURLResponse)?.value(forHTTPHeaderField: "Content-Disposition")
      ?? ""
    if response.canShowMIMEType && !disposition.lowercased().hasPrefix("attachment") {
      decisionHandler(.allow)
      return
    }
    push("download", url?.absoluteString ?? "")
    decisionHandler(downloadDirectory != nil && permitsDownload(url) ? .download : .cancel)
  }
  private func permitsDownload(_ url: URL?) -> Bool {
    guard let url, ["http", "https"].contains(url.scheme ?? ""), url.user == nil,
      url.password == nil
    else {
      return false
    }
    return origins.isEmpty || origins.contains(origin(url))
  }
  func webView(
    _ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload
  ) {
    download.delegate = self
  }
  func webView(
    _ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload
  ) {
    download.delegate = self
  }
  func download(
    _ download: WKDownload, decideDestinationUsing response: URLResponse,
    suggestedFilename: String, completionHandler: @escaping (URL?) -> Void
  ) {
    guard let directory = downloadDirectory, permitsDownload(response.url),
      !["", ".", ".."].contains(suggestedFilename), !suggestedFilename.contains("/")
    else {
      completionHandler(nil)
      return
    }
    let target = directory.appendingPathComponent(suggestedFilename, isDirectory: false)
    guard !FileManager.default.fileExists(atPath: target.path),
      !downloads.values.contains(where: { $0.path == target.path })
    else {
      completionHandler(nil)
      return
    }
    let observer = download.progress.observe(\.fractionCompleted, options: [.new]) {
      [weak self] progress, _ in
      let value = progress.fractionCompleted
      DispatchQueue.main.async {
        self?.push("downloadProgress", ["path": target.path, "fraction": value])
      }
    }
    downloads[download] = (target.path, observer)
    push("downloadStarted", ["url": response.url?.absoluteString ?? "", "path": target.path])
    completionHandler(target)
  }
  func downloadDidFinish(_ download: WKDownload) {
    finishDownload(download, true)
  }
  func download(_ download: WKDownload, didFailWithError error: Error, resumeData: Data?) {
    finishDownload(download, false)
  }
  private func finishDownload(_ download: WKDownload, _ success: Bool) {
    guard let item = downloads.removeValue(forKey: download) else { return }
    push(
      "downloadFinished",
      [
        "path": item.path, "success": success,
        "url": download.originalRequest?.url?.absoluteString ?? "",
      ])
  }
  func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
    cancelDecisions()
    push("started", webView.url?.absoluteString ?? "")
  }
  func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
    push("finished", webView.url?.absoluteString ?? "")
  }
  func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
    push("error", error.localizedDescription)
  }
  func webView(
    _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
    withError error: Error
  ) { push("error", error.localizedDescription) }
  func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { push("terminated", true) }
  private func cancelDecisions() {
    let pending = decisions
    decisions.removeAll()
    for reply in pending.values { reply(nil) }
  }
  private func request(_ kind: String, _ info: [String: Any], _ reply: @escaping (Any?) -> Void) {
    guard !disposed, decisions.count < 32 else {
      reply(nil)
      return
    }
    let token = UUID().uuidString
    var data = info
    data["token"] = token
    decisions[token] = reply
    push(kind, data)
    DispatchQueue.main.asyncAfter(deadline: .now() + 30) { [weak self] in
      self?.decisions.removeValue(forKey: token)?(nil)
    }
  }
  #if os(macOS)
    func webView(
      _ webView: WKWebView, runOpenPanelWith parameters: WKOpenPanelParameters,
      initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping ([URL]?) -> Void
    ) {
      if interceptFiles {
        request(
          "fileChooser",
          [
            "multiple": parameters.allowsMultipleSelection,
            "directory": parameters.allowsDirectories, "origin": origin(frame.request.url),
          ]
        ) { answer in
          guard let paths = answer as? [String], !paths.isEmpty,
            parameters.allowsMultipleSelection || paths.count == 1,
            paths.allSatisfy({ ($0 as NSString).isAbsolutePath })
          else {
            completionHandler(nil)
            return
          }
          completionHandler(paths.map { URL(fileURLWithPath: $0) })
        }
        return
      }
      guard let window = webView.window else {
        completionHandler(nil)
        return
      }
      let panel = NSOpenPanel()
      panel.allowsMultipleSelection = parameters.allowsMultipleSelection
      panel.canChooseDirectories = parameters.allowsDirectories
      panel.beginSheetModal(for: window) { result in
        completionHandler(result == .OK ? panel.urls : nil)
      }
    }
  #endif
  func webViewDidClose(_ webView: WKWebView) { push("closeRequested", true) }
  func webView(
    _ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
    initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void
  ) {
    guard dialogs else {
      completionHandler()
      return
    }
    request("dialog", ["type": "alert", "message": message, "origin": origin(frame.request.url)]) {
      _ in completionHandler()
    }
  }
  func webView(
    _ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
    initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void
  ) {
    guard dialogs else {
      completionHandler(false)
      return
    }
    request("dialog", ["type": "confirm", "message": message, "origin": origin(frame.request.url)])
    { answer in completionHandler(answer as? Bool ?? false) }
  }
  func webView(
    _ webView: WKWebView, runJavaScriptTextInputPanelWithPrompt prompt: String,
    defaultText: String?, initiatedByFrame frame: WKFrameInfo,
    completionHandler: @escaping (String?) -> Void
  ) {
    guard dialogs else {
      completionHandler(nil)
      return
    }
    request(
      "dialog",
      [
        "type": "prompt", "message": prompt, "default": defaultText ?? "",
        "origin": origin(frame.request.url),
      ]
    ) { answer in completionHandler(answer as? String) }
  }
  func webView(
    _ webView: WKWebView, requestMediaCapturePermissionFor site: WKSecurityOrigin,
    initiatedByFrame frame: WKFrameInfo, type: WKMediaCaptureType,
    decisionHandler: @escaping (WKPermissionDecision) -> Void
  ) {
    let base = site.protocol + "://" + site.host + (site.port == 0 ? "" : ":\(site.port)")
    let source = origin(URL(string: base))
    guard capture, frame.isMainFrame, trusted.contains(source), origin(webView.url) == source else {
      decisionHandler(.deny)
      return
    }
    let devices =
      type == .camera
      ? ["camera"] : type == .microphone ? ["microphone"] : ["camera", "microphone"]
    request("permission", ["origin": source, "resources": devices]) { answer in
      decisionHandler((answer as? Bool) == true ? .grant : .deny)
    }
  }
  func run(_ op: String, _ r: [String: Any], _ done: @escaping Reply) throws {
    if let task = rules, !filtering, ["load", "html", "restoreState"].contains(op) {
      Task { @MainActor in
        do {
          let rule = try await task.value
          guard !disposed else { throw Failure.message("WebView closed") }
          if !filtering {
            web.configuration.userContentController.add(rule)
            filtering = true
          }
          try run(op, r, done)
        } catch { done(nil, error) }
      }
      return
    }
    let store = web.configuration.websiteDataStore
    let cookies = store.httpCookieStore
    switch op {
    #if os(iOS)
      case "place":
        guard let rect = r["rect"] as? [CGFloat], rect.count == 5,
          let container = UIApplication.shared.connectedScenes.compactMap({ $0 as? UIWindowScene })
            .first(where: { $0.activationState == .foregroundActive })?.windows.first(where: {
              $0.isKeyWindow
            })?.rootViewController?.view
        else { throw Failure.message("Missing view container") }
        if web.superview !== container { container.addSubview(web) }
        web.frame = CGRect(x: rect[0], y: rect[1], width: rect[2], height: rect[3])
        web.isHidden = web.frame.isEmpty
        web.layer.zPosition = CGFloat(r["layer"] as? Int ?? 0)
        if let clip = r["clip"] as? [CGFloat], clip.count == 4 {
          let shape = CAShapeLayer()
          shape.path = CGPath(rect: CGRect(x: clip[0], y: clip[1], width: clip[2], height: clip[3]), transform: nil)
          web.layer.mask = shape
        } else { web.layer.mask = nil }
        if web.isHidden { web.endEditing(true) }
        else if r["focused"] as? Bool == true { web.becomeFirstResponder() }
    #endif
    case "viewport":
      guard web.superview == nil, let width = r["width"] as? CGFloat,
        let height = r["height"] as? CGFloat
      else {
        throw Failure.message("Use the MAUI layout to size a mounted WebView")
      }
      web.frame = CGRect(x: 0, y: 0, width: width, height: height)
    case "resource":
      try resources.complete(r["token"] as? String ?? "", r["value"] as? [String: String])
    case "popups": popup = r["enabled"] as? Bool == true
    case "javascript":
      web.configuration.defaultWebpagePreferences.allowsContentJavaScript =
        r["enabled"] as? Bool == true
    case "answer":
      guard let token = r["token"] as? String, let reply = decisions.removeValue(forKey: token)
      else { throw Failure.message("Request expired") }
      reply(r["value"])
    case "saveState", "restoreState", "forgetState":
      guard let token = r["token"] as? Int else { throw Failure.message("Missing snapshot token") }
      if op == "saveState" {
        guard snapshots.count < 16, let state = web.interactionState else {
          throw Failure.message("No navigation state available")
        }
        snapshots[token] = state
      } else if op == "restoreState" {
        guard let state = snapshots[token] else { throw Failure.message("Snapshot expired") }
        cancelDecisions()
        web.interactionState = state
      } else {
        snapshots.removeValue(forKey: token)
      }
    case "screenshot":
      guard !web.bounds.isEmpty else { throw Failure.message("Set a nonempty viewport first") }
      web.takeSnapshot(with: nil) { image, error in
        #if os(iOS)
          let data = image?.pngData()
        #else
          let data = image?.tiffRepresentation.flatMap {
            NSBitmapImageRep(data: $0)?.representation(using: .png, properties: [:])
          }
        #endif
        done(data?.base64EncodedString(), error)
      }
      return
    case "pdf", "archive":
      let result: (Result<Data, Error>) -> Void = { result in
        do { done(try result.get().base64EncodedString(), nil) } catch { done(nil, error) }
      }
      if op == "pdf" {
        web.createPDF(configuration: WKPDFConfiguration(), completionHandler: result)
      } else {
        web.createWebArchiveData(completionHandler: result)
      }
      return
    case "print":
      let name = r["name"] as? String ?? "Document"
      #if os(iOS)
        let printer = UIPrintInteractionController.shared
        let info = UIPrintInfo(dictionary: nil)
        info.jobName = name
        printer.printInfo = info
        printer.printFormatter = web.viewPrintFormatter()
        guard printer.present(animated: true, completionHandler: nil) else {
          throw Failure.message("Printing unavailable")
        }
      #else
        let job = web.printOperation(with: NSPrintInfo.shared)
        job.jobTitle = name
        guard job.run() else { throw Failure.message("Printing cancelled") }
      #endif
    case "pause":
      web.pauseAllMediaPlayback(completionHandler: { done(nil, nil) })
      return
    case "suspend":
      let next = r["enabled"] as? Bool == true
      if suspended != next {
        suspended = next
        web.setAllMediaPlaybackSuspended(next) { done(nil, nil) }
        return
      }
    case "userAgent": web.customUserAgent = r["value"] as? String
    case "enableZoom":
      #if os(iOS)
        web.scrollView.pinchGestureRecognizer?.isEnabled = r["enabled"] as? Bool ?? true
      #else
        web.allowsMagnification = r["enabled"] as? Bool ?? true
      #endif
    case "background":
      if let c = r["background"] as? [CGFloat], c.count == 4 {
        web.underPageBackgroundColor = .init(
          red: c[0] / 255, green: c[1] / 255, blue: c[2] / 255, alpha: c[3] / 255)
      }
    #if os(iOS)
      case "scrollbars":
        web.scrollView.showsHorizontalScrollIndicator = r["horizontal"] as? Bool ?? true
        web.scrollView.showsVerticalScrollIndicator = r["vertical"] as? Bool ?? true
      case "overscroll":
        let mode = r["mode"] as? Int
        web.scrollView.bounces = mode != 2
        web.scrollView.alwaysBounceVertical = mode == 0
        web.scrollView.alwaysBounceHorizontal = mode == 0
    #endif
    case "event":
      if events.isEmpty { waiting.append(done) } else { done(events.removeFirst(), nil) }
      return
    case "load":
      guard let url = URL(string: r["url"] as? String ?? "") else {
        throw Failure.message("Invalid URL")
      }
      var req = URLRequest(url: url)
      req.allHTTPHeaderFields = r["headers"] as? [String: String]
      if let body = r["body"] as? [UInt8] {
        req.httpMethod = "POST"
        req.httpBody = Data(body)
      }
      web.load(req)
    case "html":
      web.loadHTMLString(
        r["html"] as? String ?? "", baseURL: (r["base"] as? String).flatMap { URL(string: $0) })
    case "scripts":
      replaceScripts(web.configuration.userContentController, r)
    case "eval":
      let source = r["source"] as? String ?? ""
      if let name = r["world"] as? String {
        web.evaluateJavaScript(source, in: nil, in: .world(name: name)) { result in
          switch result {
          case .success(let value): done(value, nil)
          case .failure(let error): done(nil, error)
          }
        }
      } else {
        web.evaluateJavaScript(source, completionHandler: done)
      }
      return
    case "url":
      done(web.url?.absoluteString, nil)
      return
    case "title":
      done(web.title, nil)
      return
    case "back": web.goBack()
    case "forward": web.goForward()
    case "stop": web.stopLoading()
    case "reload": web.reload()
    case "history", "go":
      let list = web.backForwardList
      let items = list.backList + [list.currentItem].compactMap { $0 } + list.forwardList
      if op == "history" {
        done(
          [
            "current": list.currentItem == nil ? -1 : list.backList.count,
            "entries": items.map { $0.url.absoluteString },
          ], nil)
        return
      }
      guard let index = r["index"] as? Int, items.indices.contains(index) else {
        throw Failure.message("Invalid history index")
      }
      web.go(to: items[index])
    case "zoom": web.pageZoom = r["factor"] as? CGFloat ?? 1
    case "clearData", "clearCache":
      let kinds: Set<String> =
        op == "clearData"
        ? WKWebsiteDataStore.allWebsiteDataTypes()
        : [WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache]
      store.removeData(ofTypes: kinds, modifiedSince: Date.distantPast) { done(nil, nil) }
      return
    case "cookies":
      guard let url = URL(string: r["url"] as? String ?? ""), let host = url.host else {
        throw Failure.message("Invalid cookie URL")
      }
      cookies.getAllCookies { items in
        var result: [[String: Any]] = []
        for c in items {
          if c.isSecure && url.scheme != "https" { continue }
          if !(host == c.domain
            || (c.domain.hasPrefix(".")
              && (host.hasSuffix(c.domain) || host == String(c.domain.dropFirst()))))
          {
            continue
          }
          let path = url.path.isEmpty ? "/" : url.path
          if path != c.path && !path.hasPrefix(c.path.hasSuffix("/") ? c.path : c.path + "/") {
            continue
          }
          result.append([
            "name": c.name, "value": c.value, "domain": c.domain, "path": c.path,
            "secure": c.isSecure, "httpOnly": c.isHTTPOnly,
          ])
        }
        done(result, nil)
      }
      return
    case "setCookie", "deleteCookie":
      guard let c = r["cookie"] as? [String: Any] else { throw Failure.message("Invalid cookie") }
      var props: [HTTPCookiePropertyKey: Any] = [:]
      props[.name] = c["name"]
      props[.value] = c["value"]
      props[.domain] = c["domain"]
      props[.path] = c["path"]
      if c["secure"] as? Bool == true { props[.secure] = "TRUE" }
      if c["httpOnly"] as? Bool == true { props[HTTPCookiePropertyKey("HttpOnly")] = "TRUE" }
      guard let cookie = HTTPCookie(properties: props) else {
        throw Failure.message("Invalid cookie")
      }
      if op == "setCookie" {
        cookies.setCookie(cookie) { done(nil, nil) }
      } else {
        cookies.delete(cookie) { done(nil, nil) }
      }
      return
    default: throw Failure.message("Unsupported WebKit operation")
    }
    done(nil, nil)
  }
}
#if os(macOS)
  @_cdecl("maui_webview_create")
  func create(_ args: UnsafePointer<CChar>) -> UnsafeMutableRawPointer? {
    guard Thread.isMainThread,
      let r = try? JSONSerialization.jsonObject(with: Data(String(cString: args).utf8))
        as? [String: Any], let id = r["id"] as? Int
    else { return nil }
    let session = Browser(r)
    sessions[id] = session
    return Unmanaged.passUnretained(session.web).toOpaque()
  }
#endif
private func handle(_ r: [String: Any], _ done: @escaping Reply) throws {
  DispatchQueue.main.async {
    do {
      guard let id = r["id"] as? Int, let op = r["op"] as? String else {
        throw Failure.message("Invalid WebView call")
      }
      if op == "create" {
        if sessions[id] == nil { sessions[id] = Browser(r) }
        done(nil, nil)
        return
      }
      if op == "close" {
        sessions.removeValue(forKey: id)?.close()
        done(nil, nil)
        return
      }
      guard let session = sessions[id] else { throw Failure.message("WebView closed") }
      try session.run(op, r, done)
    } catch { done(nil, error) }
  }
}
