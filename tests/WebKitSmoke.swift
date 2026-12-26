// Compile with platforms/apple/Sources/Plugin.swift on macOS.
import AppKit
import WebKit

private var pending = [UInt64: CheckedContinuation<Any, Error>]()
private var next: UInt64 = 0
private let complete: Completion = { token, result, error in
  guard let reply = pending.removeValue(forKey: token) else { fatalError("Duplicate reply") }
  do {
    if let error { throw Failure.message(String(cString: error)) }
    let data = Data(String(cString: result!).utf8)
    reply.resume(
      returning: try JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]))
  } catch { reply.resume(throwing: error) }
}

@main struct Smoke {
  @MainActor @discardableResult
  static func call(_ op: String, _ args: [String: Any] = [:]) async throws -> Any {
    var input = args
    input["op"] = op
    input["id"] = 1
    let data = try JSONSerialization.data(withJSONObject: input)
    return try await withCheckedThrowingContinuation { reply in
      next += 1
      pending[next] = reply
      String(decoding: data, as: UTF8.self).withCString { invoke(next, $0, complete) }
    }
  }
  @MainActor
  static func waitFor(_ name: String) async throws -> Any {
    while true {
      let event = try await call("event") as! [String: Any]
      if event["kind"] as? String == "error" { throw Failure.message(String(describing: event)) }
      if event["kind"] as? String == name { return event["data"]! }
    }
  }
  @MainActor
  static func run() async throws {
    let root = "app-doc://local/index.html"
    let resources = [
      root: [
        "mime": "text/html",
        "body": Data("<script src='test.js'></script><p>WebKit test</p>".utf8)
          .base64EncodedString(),
      ],
      "app-doc://local/test.js": [
        "mime": "application/javascript",
        "body": Data("document.title='loaded'".utf8).base64EncodedString(),
      ],
    ]
    let input: [String: Any] = [
      "id": 1, "javascript": true, "resources": resources, "customSchemes": ["app-test"],
      "interceptDialogs": true, "incognito": true,
      "blockedPrefixes": ["https://blocked.invalid/"],
    ]
    let data = try JSONSerialization.data(withJSONObject: input)
    let ptr = String(decoding: data, as: UTF8.self).withCString { create($0) }!
    let view = Unmanaged<WKWebView>.fromOpaque(ptr).takeUnretainedValue()
    try await call("viewport", ["width": 480, "height": 360])
    precondition(view.bounds.width == 480 && view.bounds.height == 360)
    try await call("load", ["url": root])
    _ = try await waitFor("finished")
    let title = try await call("eval", ["source": "document.title"])
    precondition(title as? String == "loaded")
    try await call("saveState", ["token": 42])
    try await call("eval", ["source": "setTimeout(()=>window.answer=prompt('Color'),1);true"])
    let dialog = try await waitFor("dialog") as! [String: Any]
    try await call("answer", ["token": dialog["token"]!, "value": "blue"])
    let response = try await call("eval", ["source": "window.answer"])
    precondition(response as? String == "blue")
    try await call("pause")
    for enabled in [true, false] { try await call("suspend", ["enabled": enabled]) }
    for op in ["screenshot", "pdf", "archive"] {
      let result = try await call(op)
      let bytes = Data(base64Encoded: result as! String)!
      if op == "screenshot" { precondition(bytes.starts(with: [137, 80, 78, 71])) }
      if op == "pdf" { precondition(bytes.starts(with: Data("%PDF".utf8))) }
      if op == "archive" {
        _ = try PropertyListSerialization.propertyList(from: bytes, options: [], format: nil)
      }
      print(op, bytes.count)
    }
    try await call("load", ["url": "app-test://local/second"])
    let request = try await waitFor("resource") as! [String: Any]
    let html = Data("<title>second</title>".utf8).base64EncodedString()
    try await call(
      "resource", ["token": request["token"]!, "value": ["mime": "text/html", "body": html]])
    _ = try await waitFor("finished")
    let second = try await call("title")
    precondition(second as? String == "second")
    try await call("restoreState", ["token": 42])
    let restored = try await call("history") as! [String: Any]
    let entries = restored["entries"] as! [String]
    precondition(entries[restored["current"] as! Int] == root)
    try await call("forgetState", ["token": 42])
    precondition(!view.configuration.websiteDataStore.isPersistent)
    let cookie = ["name": "sample", "value": "test", "domain": "example.invalid", "path": "/"]
    try await call("setCookie", ["cookie": cookie])
    try await call("clearCache")
    let stored = try await call("cookies", ["url": "https://example.invalid/"]) as! [[String: Any]]
    precondition(stored.contains { $0["name"] as? String == "sample" })
    try await call("clearData")
    let empty = try await call("cookies", ["url": "https://example.invalid/"]) as! [[String: Any]]
    precondition(empty.isEmpty)
    try await call("close")
    try await call("close")
    print("WebKit checks passed")
  }
  @MainActor static func main() {
    let app = NSApplication.shared
    app.setActivationPolicy(.prohibited)
    DispatchQueue.main.asyncAfter(deadline: .now() + 30) {
      print("WebKit timed out")
      exit(2)
    }
    Task { @MainActor in
      do {
        try await run()
        exit(0)
      } catch {
        print(error)
        exit(1)
      }
    }
    app.run()
  }
}
