// Runs one checks file inside the real UI in WebKit, the engine Tauri uses on macOS.
// Usage: harness <port> <helpers.js> <checks.js> [screenshot folder]
import AppKit
import WebKit

final class Screenshots: NSObject, WKScriptMessageHandlerWithReply {
    weak var view: WKWebView?
    let folder: String?
    init(folder: String?) { self.folder = folder }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage,
                               replyHandler reply: @escaping (Any?, String?) -> Void) {
        guard let folder, let view else { return reply(true, nil) }
        view.takeSnapshot(with: nil) { image, _ in
            if let tiff = image?.tiffRepresentation, let bitmap = NSBitmapImageRep(data: tiff),
               let png = bitmap.representation(using: .png, properties: [:]) {
                try? png.write(to: URL(fileURLWithPath: "\(folder)/\(message.body).png"))
            }
            reply(true, nil)
        }
    }
}

let args = CommandLine.arguments
let name = URL(fileURLWithPath: args[3]).deletingPathExtension().lastPathComponent
let script = try String(contentsOfFile: args[2], encoding: .utf8) + "\n"
    + String(contentsOfFile: args[3], encoding: .utf8)
    + "\nreturn JSON.stringify({ results, errors: window.__errs });"

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let screenshots = Screenshots(folder: args.count > 4 ? args[4] : nil)
let config = WKWebViewConfiguration()
config.websiteDataStore = .nonPersistent()
config.userContentController.addScriptMessageHandler(screenshots, contentWorld: .page, name: "screenshot")
let view = WKWebView(frame: NSRect(x: 0, y: 0, width: 1440, height: 900), configuration: config)
screenshots.view = view
// Every window counts as covered while the screen is locked, and WebKit all but stops drawing covered ones.
let detection = NSSelectorFromString("_setWindowOcclusionDetectionEnabled:")
if view.responds(to: detection) { view.perform(detection, with: nil) }
// Animations and layout only run for a view that is in a window.
let window = NSWindow(contentRect: view.frame, styleMask: [.borderless], backing: .buffered, defer: false)
window.contentView = view
window.orderBack(nil)
view.load(URLRequest(url: URL(string: "http://127.0.0.1:\(args[1])/index.html")!))

func finish(_ json: String) -> Never {
    struct Result: Decodable { let name: String; let passed: Bool }
    struct Report: Decodable { let results: [Result]; let errors: [String] }
    guard let report = try? JSONDecoder().decode(Report.self, from: Data(json.utf8)), !report.results.isEmpty else {
        print("FAIL \(name): no results\n\(json)")
        exit(1)
    }
    let failed = report.results.filter { !$0.passed }
    print("\(failed.isEmpty && report.errors.isEmpty ? "ok  " : "FAIL") \(name): \(report.results.count - failed.count)/\(report.results.count)")
    failed.forEach { print("     failed: \($0.name)") }
    report.errors.forEach { print("     page error: \($0)") }
    if !failed.isEmpty { print("     \(json)") }
    exit(failed.isEmpty && report.errors.isEmpty ? 0 : 1)
}

/// Start once the app has loaded its first circuit and simulated it.
func start(after tries: Int = 0) {
    view.evaluateJavaScript("!!window.__t?.state.simSummary") { ready, _ in
        if ready as? Bool == true || tries > 150 {
            view.callAsyncJavaScript(script, arguments: [:], in: nil, in: .page) { outcome in
                switch outcome {
                case .success(let value): finish(value as? String ?? "")
                case .failure(let error): finish("\((error as NSError).userInfo)")
                }
            }
        } else {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { start(after: tries + 1) }
        }
    }
}
start()
DispatchQueue.main.asyncAfter(deadline: .now() + 90) { finish("timed out") }
app.run()
