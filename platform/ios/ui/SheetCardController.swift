import UIKit

/// The native page menu sits below its navigation bar and above the keyboard.
@MainActor
final class SheetCardController: UIViewController, UIGestureRecognizerDelegate {
    let slot = UIView()
    var readingPane: (() -> CGRect?)?
    var appearing: (() -> Void)?
    var close: (() -> Void)?
    private(set) lazy var pageWidth = slot.widthAnchor.constraint(lessThanOrEqualToConstant: 0)

    override func viewDidLoad() {
        super.viewDidLoad()
        slot.clipsToBounds = true
        slot.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(slot)
        // Let Slint handle vertical drags without the sheet cancelling its touch stream.
        // The recognizer only arbitrates with UIKit. TouchView still sends every sample.
        let scroll = UIPanGestureRecognizer(target: nil, action: nil)
        scroll.maximumNumberOfTouches = 1
        scroll.cancelsTouchesInView = false
        scroll.delaysTouchesEnded = false
        scroll.delegate = self
        slot.addGestureRecognizer(scroll)
        view.keyboardLayoutGuide.usesBottomSafeArea = false
        // With native controls the bar takes a column beside the body. The
        // node editor renders its own header and uses the entire card.
        let ownHeader = navigationController?.isNavigationBarHidden == true
        let width = slot.widthAnchor.constraint(equalTo: ownHeader ? view.widthAnchor : view.safeAreaLayoutGuide.widthAnchor)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            slot.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            slot.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            slot.centerXAnchor.constraint(equalTo: ownHeader ? view.centerXAnchor : view.safeAreaLayoutGuide.centerXAnchor),
            width, pageWidth,
        ])
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        guard touch.type == .direct else { return false }
        // Native bars sit outside the slot. Slint places its header inside the
        // reading pane, which can start below the hinge even with no safe inset.
        guard navigationController?.isNavigationBarHidden == true else { return true }
        guard let pane = readingPane?() else { return false }
        let point = touch.location(in: slot)
        return pane.contains(point) && point.y >= pane.minY + 44
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let pan = gestureRecognizer as? UIPanGestureRecognizer else { return true }
        let velocity = pan.velocity(in: slot)
        return abs(velocity.y) > abs(velocity.x)
    }

    override func accessibilityPerformEscape() -> Bool {
        guard let close else { return super.accessibilityPerformEscape() }
        close()
        return true
    }

    override func viewIsAppearing(_ animated: Bool) {
        super.viewIsAppearing(animated)
        let mount = appearing
        appearing = nil
        mount?()
    }
}
