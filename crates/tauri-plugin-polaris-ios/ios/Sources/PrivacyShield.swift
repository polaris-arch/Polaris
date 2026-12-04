import UIKit
import WebKit

/// Covers the app while its scene is inactive and the privacy lock is on, so the App Switcher
/// card and the background snapshot never show app content (privacy lock design §5.1).
///
/// The cover goes up on resign active: the App Switcher shows the live window while the app is
/// only inactive, before any background snapshot. On activation the renderer first resolves the
/// lock (`__polarisPrivacyResume` asks the backend and paints the lock screen), then the cover is
/// removed. A JS error or a missing hook still removes it (fail open, at most one extra frame).
@MainActor
final class PrivacyShield {
    var enabled = false {
        didSet { if !enabled { remove() } }
    }
    private weak var webview: WKWebView?
    private var covers: [UIView] = []

    init(webview: WKWebView) {
        self.webview = webview
        let center = NotificationCenter.default
        _ = center.addObserver(forName: UIScene.willDeactivateNotification, object: nil, queue: .main) { [weak self] note in
            let scene = note.object as? UIWindowScene
            MainActor.assumeIsolated { self?.cover(scene) }
        }
        _ = center.addObserver(forName: UIScene.didActivateNotification, object: nil, queue: .main) { [weak self] note in
            let scene = note.object as? UIScene
            MainActor.assumeIsolated { self?.reveal(scene) }
        }
    }

    private func cover(_ scene: UIWindowScene?) {
        guard enabled, covers.isEmpty, let scene else { return }
        // Same opaque color as the launch screen; no blur, which keeps outlines readable.
        let color = webview?.themeColor ?? .systemBackground
        covers = scene.windows.map { window in
            let cover = UIView(frame: window.bounds)
            cover.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            cover.backgroundColor = color
            window.addSubview(cover)
            return cover
        }
    }

    private func reveal(_ scene: UIScene?) {
        guard !covers.isEmpty else { return }
        guard let webview else { return remove() }
        webview.callAsyncJavaScript(
            "await window.__polarisPrivacyResume?.()", arguments: [:], in: nil, in: .page
        ) { [weak self, weak scene] _ in
            // Deactivated again while the renderer resolved the lock: keep the cover for the next activation.
            if scene?.activationState == .foregroundInactive || scene?.activationState == .background { return }
            self?.remove()
        }
    }

    private func remove() {
        covers.forEach { $0.removeFromSuperview() }
        covers.removeAll()
    }
}
