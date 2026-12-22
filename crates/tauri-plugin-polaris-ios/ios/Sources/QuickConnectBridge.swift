import WebKit

/// Tells the page that a widget's Connect opened the App, so it presses its own button.
/// Same contract as Android's `installQuickConnectBridge`; the page side is `quick-connect.ts`.
/// The page asks, because a cold start has the request before there is a page.
@MainActor
final class QuickConnectBridge: NSObject, WKScriptMessageHandlerWithReply {
    private static let script = """
        window.polarisQuickConnect ??= { onmessage: null, postMessage() {
          webkit.messageHandlers.polarisQuickConnect.postMessage('ask').then(data => data && this.onmessage?.({ data }));
        } };
        """
    private weak var webview: WKWebView?
    private let refused: (String) -> Void

    /// `refused` receives why the widget could not connect by itself.
    init(webview: WKWebView, refused: @escaping (String) -> Void) {
        self.webview = webview
        self.refused = refused
        super.init()
        let content = webview.configuration.userContentController
        content.addScriptMessageHandler(self, contentWorld: .page, name: "polarisQuickConnect")
        content.addUserScript(WKUserScript(source: Self.script, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        NotificationCenter.default.addObserver(self, selector: #selector(requested), name: QuickConnectRequest.notification, object: nil)
    }

    @objc private func requested() {
        webview?.evaluateJavaScript("dispatchEvent(new Event('polaris-quick-connect'))")
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage,
                               replyHandler: @escaping @MainActor (Any?, String?) -> Void) {
        // The cold page may ask before attaching to a UIWindow. Bind the
        // receipt to its originating view and main frame, not window state.
        guard let webview, message.webView === webview,
              controller === webview.configuration.userContentController,
              message.frameInfo.isMainFrame, message.body as? String == "ask" else {
            replyHandler(nil, nil)
            return
        }
        let request = QuickConnectRequest.take()
        if let reason = request?.refusalReason { refused(reason) }
        replyHandler(request == nil ? nil : "connect", nil)
    }
}
