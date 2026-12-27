import UIKit

/// The native page menu sits below its navigation bar and above the keyboard.
@MainActor
final class SheetCardController: UIViewController {
    let slot = UIView()
    var appearing: (() -> Void)?
    var close: (() -> Void)?
    private(set) lazy var pageWidth = slot.widthAnchor.constraint(lessThanOrEqualToConstant: 0)

    override func viewDidLoad() {
        super.viewDidLoad()
        slot.clipsToBounds = true
        slot.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(slot)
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
