import UIKit

/// The native page menu sits below its navigation bar and above the keyboard.
@MainActor
final class SheetCardController: UIViewController {
    let slot = UIView()
    var close: (() -> Void)?
    private(set) lazy var pageWidth = slot.widthAnchor.constraint(lessThanOrEqualToConstant: 0)

    override func viewDidLoad() {
        super.viewDidLoad()
        slot.clipsToBounds = true
        slot.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(slot)
        view.keyboardLayoutGuide.usesBottomSafeArea = false
        // Folded, the status area and the buttons stand in a column beside the body.
        let width = slot.widthAnchor.constraint(equalTo: view.safeAreaLayoutGuide.widthAnchor)
        width.priority = .defaultHigh
        NSLayoutConstraint.activate([
            slot.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            slot.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            slot.centerXAnchor.constraint(equalTo: view.safeAreaLayoutGuide.centerXAnchor),
            width, pageWidth,
        ])
    }

    override func accessibilityPerformEscape() -> Bool {
        guard let close else { return super.accessibilityPerformEscape() }
        close()
        return true
    }
}
