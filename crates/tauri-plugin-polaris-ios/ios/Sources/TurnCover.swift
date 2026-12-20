import UIKit
import WebKit

/// Keeps the old picture over the page while the phone turns.
///
/// UIKit gives the WebView its new size before the turn starts, and the page then
/// rearranges over the next frames. Uncovered, a turn shows every one of those steps.
/// Duo and iPad turn their system controls with the page, so they go without.
@MainActor
final class TurnCover: UIViewController {
    private weak var observer: ViewportObserver?

    /// A child controller hears about every turn of its parent.
    static func install(for observer: ViewportObserver, in root: UIViewController?) {
        guard let root, UIDevice.current.userInterfaceIdiom == .phone,
              !root.children.contains(where: { $0 is TurnCover }) else { return }
        let cover = TurnCover()
        cover.observer = observer
        root.addChild(cover)
        cover.didMove(toParent: root)
    }

    override func viewWillTransition(to size: CGSize, with coordinator: any UIViewControllerTransitionCoordinator) {
        super.viewWillTransition(to: size, with: coordinator)
        guard let observer, !observer.hasHinge, let webview = observer.superview as? WKWebView, let host = webview.superview,
              coordinator.isAnimated, (size.width > size.height) != (host.bounds.width > host.bounds.height),
              let picture = webview.snapshotView(afterScreenUpdates: false) else { return }
        let cover = UIView(frame: host.bounds)
        cover.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        cover.backgroundColor = webview.underPageBackgroundColor
        picture.center = CGPoint(x: cover.bounds.midX, y: cover.bounds.midY)
        picture.autoresizingMask = [.flexibleTopMargin, .flexibleBottomMargin, .flexibleLeftMargin, .flexibleRightMargin]
        cover.addSubview(picture)
        host.insertSubview(cover, aboveSubview: webview)
        let turn = coordinator.transitionDuration
        // Animations started here directly would not run: UIKit is still preparing the turn.
        coordinator.animate { _ in
            UIView.animate(withDuration: turn * 0.6, delay: turn * 0.4,
                           options: [.curveEaseInOut, .overrideInheritedDuration, .overrideInheritedCurve]) { cover.alpha = 0 }
        } completion: { _ in cover.removeFromSuperview() }
    }
}
