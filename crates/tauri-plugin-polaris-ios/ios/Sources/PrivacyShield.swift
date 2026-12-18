import UIKit
import WebKit

/// Covers the app while its scene is inactive and the privacy lock is on, so the App Switcher
/// card and the background snapshot never show app content (privacy lock design §5.1).
///
/// The cover goes up on resign active: the App Switcher shows the live window while the app is
/// only inactive, before any background snapshot. On activation the renderer first resolves the
/// lock (`__polarisPrivacyResume` asks the backend and paints the lock screen), then the cover is
/// removed. A JS error or a missing hook still removes it (fail open, at most one extra frame).
///
/// A system authentication prompt over the lock screen also deactivates the scene, but the window
/// then shows only the lock screen, so no cover goes up: otherwise the user sees a blank cover
/// after the prompt until the handshake finishes. The cover still goes up when the app enters the
/// background (the snapshot is taken after that notification): a prompt that succeeded before the
/// scene became active again leaves unlocked content in a window that never deactivates a second time.
@MainActor
final class PrivacyShield {
    var enabled = false {
        didSet { if !enabled { remove() } }
    }
    /// A system authentication prompt is up over the lock screen.
    var authenticating = false
    private weak var webview: WKWebView?
    private var covers: [UIView] = []

    init(webview: WKWebView) {
        self.webview = webview
        let center = NotificationCenter.default
        _ = center.addObserver(forName: UIScene.willDeactivateNotification, object: nil, queue: .main) { [weak self] note in
            let scene = note.object as? UIWindowScene
            MainActor.assumeIsolated { self?.cover(scene) }
        }
        _ = center.addObserver(forName: UIScene.didEnterBackgroundNotification, object: nil, queue: .main) { [weak self] note in
            let scene = note.object as? UIWindowScene
            MainActor.assumeIsolated { self?.cover(scene, evenWhileAuthenticating: true) }
        }
        _ = center.addObserver(forName: UIScene.didActivateNotification, object: nil, queue: .main) { [weak self] note in
            let scene = note.object as? UIScene
            MainActor.assumeIsolated { self?.reveal(scene) }
        }
    }

    private func cover(_ scene: UIWindowScene?, evenWhileAuthenticating: Bool = false) {
        guard enabled, evenWhileAuthenticating || !authenticating, covers.isEmpty, let scene else { return }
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
            // Deactivated again while the renderer resolved the lock: keep the cover for the next activation,
            // unless it is the lock screen's own authentication prompt (the lock screen is painted by now).
            guard let self else { return }
            if !self.authenticating, scene?.activationState == .foregroundInactive || scene?.activationState == .background { return }
            self.remove(animated: true)
        }
    }

    private func remove(animated: Bool = false) {
        // Forget the covers at once, so a new deactivation puts up a fresh one above a fading one.
        let gone = covers
        covers.removeAll()
        guard animated else { return gone.forEach { $0.removeFromSuperview() } }
        UIView.animate(withDuration: 0.25) { gone.forEach { $0.alpha = 0 } } completion: { _ in
            gone.forEach { $0.removeFromSuperview() }
        }
    }
}
