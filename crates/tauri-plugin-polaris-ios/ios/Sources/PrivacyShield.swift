import UIKit

/// Covers the app while its scene is inactive and the privacy lock is on, so the App Switcher
/// card and the background snapshot never show app content (privacy lock design §5.1).
///
/// The cover goes up on resign active: the App Switcher shows the live window while the app is
/// only inactive, before any background snapshot. On activation the renderer prepares its current
/// lock state before removal. The renderer may decline preparation if it is gone.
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
    typealias RendererReady = @MainActor @Sendable () -> Void
    /// A true result accepts responsibility for calling ready on the main actor.
    typealias PrepareReveal = @MainActor (_ ready: @escaping RendererReady) -> Bool

    private final class RevealReceipt: Sendable {}

    @MainActor
    private final class CoverBatch {
        let views: [UIView]
        var revealReceipt: RevealReceipt?
        init(_ views: [UIView]) { self.views = views }
    }

    private let rendererColor: @MainActor () -> UIColor?
    private let prepareReveal: PrepareReveal
    private var activeCover: CoverBatch?

    init(rendererColor: @escaping @MainActor () -> UIColor?, prepareReveal: @escaping PrepareReveal) {
        self.rendererColor = rendererColor
        self.prepareReveal = prepareReveal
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
        guard enabled, evenWhileAuthenticating || !authenticating, activeCover == nil,
              let scene, !scene.windows.isEmpty else { return }
        // Same opaque color as the launch screen; no blur, which keeps outlines readable.
        let color = rendererColor() ?? .systemBackground
        let views = scene.windows.map { window in
            let cover = UIView(frame: window.bounds)
            cover.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            cover.backgroundColor = color
            window.addSubview(cover)
            return cover
        }
        activeCover = CoverBatch(views)
    }

    private func reveal(_ scene: UIScene?) {
        guard let cover = activeCover else { return }
        // One cover may survive several activations. A delayed renderer reply
        // from an earlier activation cannot acknowledge this reveal.
        let receipt = RevealReceipt()
        cover.revealReceipt = receipt
        let preparing = prepareReveal { [weak self, weak scene, weak cover] in
            // Deactivated again while the renderer resolved the lock: keep the cover for the next activation,
            // unless it is the lock screen's own authentication prompt (the lock screen is painted by now).
            guard let self, let cover, self.activeCover === cover,
                  cover.revealReceipt === receipt else { return }
            if !self.authenticating, scene?.activationState == .foregroundInactive || scene?.activationState == .background { return }
            self.remove(animated: true)
        }
        if !preparing, activeCover === cover, cover.revealReceipt === receipt { remove() }
    }

    private func remove(animated: Bool = false) {
        // Forget the covers at once, so a new deactivation puts up a fresh one above a fading one.
        guard let cover = activeCover else { return }
        activeCover = nil
        let gone = cover.views
        guard animated else { return gone.forEach { $0.removeFromSuperview() } }
        UIView.animate(withDuration: 0.25) { gone.forEach { $0.alpha = 0 } } completion: { _ in
            gone.forEach { $0.removeFromSuperview() }
        }
    }
}
