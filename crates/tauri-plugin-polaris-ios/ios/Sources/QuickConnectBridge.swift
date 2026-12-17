import WebKit

/// Tells the page that a widget's Connect opened the App, so it presses its own button.
/// Same contract as Android's `installQuickConnectBridge`; the page side is `quick-connect.ts`.
/// The page asks, because a cold start has the request before there is a page.
@MainActor
final class QuickConnectBridge: NSObject, WKScriptMessageHandlerWithReply {
    /// `OpenPolarisIntent` is compiled into the App and cannot see this module.
    private static let request = "PolarisQuickConnect"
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
        NotificationCenter.default.addObserver(self, selector: #selector(requested), name: .init(Self.request), object: nil)
    }

    @objc private func requested() {
        webview?.evaluateJavaScript("dispatchEvent(new Event('polaris-quick-connect'))")
    }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage,
                               replyHandler: @escaping @MainActor (Any?, String?) -> Void) {
        let waiting = UserDefaults.standard.volatileDomainNames.contains(Self.request)
        if waiting, let reason = UserDefaults.standard.volatileDomain(forName: Self.request)["reason"] as? String { refused(reason) }
        UserDefaults.standard.removeVolatileDomain(forName: Self.request)
        replyHandler(waiting ? "connect" : nil, nil)
    }
}
