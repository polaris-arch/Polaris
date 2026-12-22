import UIKit

/// Keeps the old picture over the page while the phone turns.
///
/// UIKit gives the content its new size before the turn starts, and the page then
/// rearranges over the next frames. Uncovered, a turn shows every one of those steps.
/// Duo and iPad turn their system controls with the page, so they go without.
@MainActor
final class TurnCover: UIViewController {
    struct Source {
        let view: UIView
        let backgroundColor: @MainActor () -> UIColor?
    }

    private var source: (@MainActor () -> Source?)?

    /// A child controller hears about every turn of its parent. The scene's
    /// current renderer supplies a view only when it needs this cover.
    static func install(in root: UIViewController?, source: @escaping @MainActor () -> Source?) {
        guard let root, UIDevice.current.userInterfaceIdiom == .phone,
              !root.children.contains(where: { $0 is TurnCover }) else { return }
        let cover = TurnCover()
        cover.source = source
        root.addChild(cover)
        cover.didMove(toParent: root)
    }

    override func viewWillTransition(to size: CGSize, with coordinator: any UIViewControllerTransitionCoordinator) {
        super.viewWillTransition(to: size, with: coordinator)
        guard let source = source?(), let host = source.view.superview,
              coordinator.isAnimated, (size.width > size.height) != (host.bounds.width > host.bounds.height),
              let picture = source.view.snapshotView(afterScreenUpdates: false) else { return }
        let cover = UIView(frame: host.bounds)
        cover.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        cover.backgroundColor = source.backgroundColor()
        picture.center = CGPoint(x: cover.bounds.midX, y: cover.bounds.midY)
        picture.autoresizingMask = [.flexibleTopMargin, .flexibleBottomMargin, .flexibleLeftMargin, .flexibleRightMargin]
        cover.addSubview(picture)
        host.insertSubview(cover, aboveSubview: source.view)
        let turn = coordinator.transitionDuration
        // Animations started here directly would not run: UIKit is still preparing the turn.
        coordinator.animate { _ in
            UIView.animate(withDuration: turn * 0.6, delay: turn * 0.4,
                           options: [.curveEaseInOut, .overrideInheritedDuration, .overrideInheritedCurve]) { cover.alpha = 0 }
        } completion: { _ in cover.removeFromSuperview() }
    }
}
