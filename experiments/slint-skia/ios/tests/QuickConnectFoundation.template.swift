// Run via quick-connect-receipt.mjs. Placeholders receive the exact current
// production Foundation statements. No app, AppIntent, WK or NetworkExtension.
import Foundation

final class Count: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func note() { lock.lock(); defer { lock.unlock() }; count += 1 }
    func read() -> Int { lock.lock(); defer { lock.unlock() }; return count }
}

@MainActor final class ContentController {}
@MainActor final class ContentConfiguration {
    let userContentController = ContentController()
}
struct FrameInformation { let isMainFrame: Bool }
@MainActor struct ReadyMessage {
    let webView: WebSink?
    let frameInfo: FrameInformation
    let body: Any?
}

@MainActor final class WebSink {
    let configuration = ContentConfiguration()
    var scripts = [String]()
    func evaluateJavaScript(_ js: String) { scripts.append(js) }
}

@MainActor struct NativeFixture {
    static let request = QuickConnectRequest.notification.rawValue
    var webview: WebSink?
    var refused: (String) -> Void

    static func produce(connect: Bool, reason: String) {
        __POLARIS_PRODUCER__
    }

    func nudge() {
        __POLARIS_NUDGE__
    }

    func ask() -> String? {
        receive(webview?.configuration.userContentController ?? ContentController(),
                .init(webView: webview, frameInfo: .init(isMainFrame: true), body: "ask"))
    }

    func receive(_ controller: ContentController, _ message: ReadyMessage) -> String? {
        var response: String?
        var replies = 0
        let replyHandler: @MainActor (Any?, String?) -> Void = { value, error in
            precondition(error == nil)
            replies += 1
            response = value as? String
        }
        func take() {
        __POLARIS_CONSUMER__
        }
        take()
        precondition(replies == 1)
        return response
    }
}

@main struct FixtureMain {
    @MainActor static func main() throws {
        if CommandLine.arguments.count > 1 {
            let probe = NativeFixture(webview: WebSink(), refused: { _ in fatalError("request replayed") })
            precondition(probe.ask() == nil)
            return
        }

        var refusal = [String]()
        let coldWeb = WebSink()
        let cold = NativeFixture(webview: coldWeb, refused: { refusal.append($0) })
        NativeFixture.produce(connect: false, reason: "opening only")
        precondition(cold.ask() == nil && refusal.isEmpty)
        NativeFixture.produce(connect: true, reason: "cold")
        // Ready inputs from a missing/other object do not consume a legitimate
        // cold receipt, even though the actual page is not mounted in a window.
        let controller = coldWeb.configuration.userContentController
        let foreign = WebSink()
        let empty = NativeFixture(webview: nil, refused: { _ in preconditionFailure("no source") })
        precondition(empty.ask() == nil)
        precondition(cold.receive(controller, .init(webView: nil, frameInfo: .init(isMainFrame: true), body: "ask")) == nil)
        precondition(cold.receive(controller, .init(webView: foreign, frameInfo: .init(isMainFrame: true), body: "ask")) == nil)
        precondition(cold.receive(foreign.configuration.userContentController,
                                  .init(webView: coldWeb, frameInfo: .init(isMainFrame: true), body: "ask")) == nil)
        precondition(cold.receive(controller, .init(webView: coldWeb, frameInfo: .init(isMainFrame: false), body: "ask")) == nil)
        precondition(cold.receive(controller, .init(webView: coldWeb, frameInfo: .init(isMainFrame: true), body: nil)) == nil)
        precondition(refusal.isEmpty)
        let coldReplies = [cold.ask(), cold.ask()]
        precondition(coldReplies == ["connect", nil] && refusal == ["cold"])

        // A notice without refusal metadata is a real request, not an empty slot.
        UserDefaults.standard.setVolatileDomain([:], forName: NativeFixture.request)
        precondition(cold.ask() == "connect" && cold.ask() == nil && refusal == ["cold"])

        // The bucket is consumed before diagnostic presentation; another ask
        // during that presentation must not see the consumed receipt.
        let nested = NativeFixture(webview: coldWeb, refused: { _ in
            precondition(cold.ask() == nil && refusal == ["cold"])
        })
        NativeFixture.produce(connect: true, reason: "nested observation")
        precondition(nested.ask() == "connect" && cold.ask() == nil)

        let notificationCount = Count()
        let token = NotificationCenter.default.addObserver(forName: .init(NativeFixture.request),
                                                           object: nil, queue: nil) { _ in
            notificationCount.note()
        }
        defer { NotificationCenter.default.removeObserver(token) }
        let web = WebSink()
        let hot = NativeFixture(webview: web, refused: { refusal.append($0) })
        NativeFixture.produce(connect: true, reason: "hot")
        precondition(notificationCount.read() == 1)
        hot.nudge(); hot.nudge()
        precondition(web.scripts.count == 2 && web.scripts[0] == web.scripts[1])
        precondition(refusal == ["cold"]) // waking never drains
        let hotReplies = [hot.ask(), hot.ask()]
        precondition(hotReplies == ["connect", nil] && refusal == ["cold", "hot"])

        NativeFixture.produce(connect: true, reason: "replaced")
        NativeFixture.produce(connect: true, reason: "newest")
        let coalescedReplies = [hot.ask(), hot.ask()]
        precondition(coalescedReplies == ["connect", nil])
        precondition(refusal == ["cold", "hot", "newest"])

        // Same binary, fresh process, while this process still has a request.
        NativeFixture.produce(connect: true, reason: "fresh-process check")
        let child = Process()
        child.executableURL = URL(fileURLWithPath: CommandLine.arguments[0])
        child.arguments = ["check-fresh-process"]
        try child.run()
        child.waitUntilExit()
        precondition(child.terminationReason == .exit && child.terminationStatus == 0)
        precondition(hot.ask() == "connect" && hot.ask() == nil)
        precondition(refusal.last == "fresh-process check")

        let responses = ["cold": coldReplies, "hot": hotReplies, "coalesced": coalescedReplies]
        let json = try JSONSerialization.data(withJSONObject: responses)
        print(String(decoding: json, as: UTF8.self))
    }
}
