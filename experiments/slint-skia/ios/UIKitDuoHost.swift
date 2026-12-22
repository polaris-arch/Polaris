import UIKit

struct ReservedRegion: Equatable {
    enum Kind: Equatable { case division, occlusion }
    var kind: Kind
    var frame: CGRect
}

struct HostedGeometry: Equatable {
    var window: ObjectIdentifier
    var scene: ObjectIdentifier
    var bounds: CGRect
    var safeInsets: UIEdgeInsets
    var scale: CGFloat
    // Native producer is still required on iOS 27.1. Empty is not Duo proof.
    var reserved: [ReservedRegion]
}

@MainActor protocol HostedSlintSurface: AnyObject {
    var contentView: UIView { get }
    var onDetails: ((HostedGeometry) -> Void)? { get set }
    func updateGeometry(_ geometry: HostedGeometry?)
    func setActive(_ active: Bool)
}

/// A true UIKit shell with an injected renderer-owned child, not a WebView
/// or a second UIWindow. A factory that does not supply the Skia surface
/// is not a passing integration test.
@MainActor final class PolarisContentController: UIViewController {
    private let surface: any HostedSlintSurface
    private let detailTitle: String
    private var takingInput = false
    private weak var observedScene: UIWindowScene?
    private var sceneObservers: [NSObjectProtocol] = []

    init(surface: any HostedSlintSurface, title: String, detailTitle: String) {
        self.surface = surface
        self.detailTitle = detailTitle
        super.init(nibName: nil, bundle: nil)
        navigationItem.title = title
        surface.onDetails = { [weak self] geometry in
            // Surface already deferred and validated this exact viewport epoch.
            self?.presentDetails(for: geometry)
        }
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        let content = surface.contentView
        precondition(content.superview == nil)
        content.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            content.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            content.topAnchor.constraint(equalTo: view.topAnchor),
            content.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        publishGeometry()
    }

    override func viewSafeAreaInsetsDidChange() {
        super.viewSafeAreaInsetsDidChange()
        publishGeometry()
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        takingInput = true
        refreshActivity()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        takingInput = false
        surface.setActive(false)
        observeScene(nil)
    }

    private func observeScene(_ scene: UIWindowScene?) {
        guard scene !== observedScene || (scene == nil && !sceneObservers.isEmpty) else { return }
        sceneObservers.forEach { NotificationCenter.default.removeObserver($0) }
        sceneObservers.removeAll()
        observedScene = scene
        guard let scene else { return }
        for name in [UIScene.didActivateNotification, UIScene.willDeactivateNotification] {
            let observer = NotificationCenter.default.addObserver(
                forName: name, object: scene, queue: .main
            ) { [weak self, weak scene] notification in
                let foreground = notification.name == UIScene.didActivateNotification
                MainActor.assumeIsolated {
                    guard let self, let scene, self.observedScene === scene else { return }
                    if foreground { self.refreshActivity() }
                    else { self.surface.setActive(false) }
                }
            }
            sceneObservers.append(observer)
        }
    }

    private func refreshActivity() {
        publishGeometry()
        surface.setActive(takingInput && view.window?.windowScene?.activationState == .foregroundActive)
    }

    private func publishGeometry() {
        let content = surface.contentView
        let window = content.window
        let scene = window?.windowScene
        let changedScene = takingInput && scene !== observedScene
        if changedScene {
            surface.setActive(false)
            observeScene(scene)
        }
        guard let window, let scene, content.bounds.width.isFinite, content.bounds.height.isFinite,
              content.bounds.width > 0, content.bounds.height > 0 else {
            surface.updateGeometry(nil)
            return
        }
        surface.updateGeometry(.init(
            window: ObjectIdentifier(window), scene: ObjectIdentifier(scene), bounds: content.bounds,
            safeInsets: content.safeAreaInsets, scale: scene.screen.scale, reserved: Self.systemReservedRegions(in: content)
        ))
        if changedScene { surface.setActive(scene.activationState == .foregroundActive) }
    }

    private static func systemReservedRegions(in content: UIView) -> [ReservedRegion] {
        guard #available(iOS 27.1, *) else { return [] }
        return [UIView.ReservedRegion.Kind.division, .occlusion].flatMap { kind in
            content.reservedRegions(kind: kind).compactMap { region in
                guard region.isActive else { return nil }
                return ReservedRegion(kind: kind == .division ? .division : .occlusion, frame: region.frame)
            }
        }
    }

    private func presentDetails(for geometry: HostedGeometry) {
        guard takingInput, let window = viewIfLoaded?.window, let scene = window.windowScene,
              scene.activationState == .foregroundActive,
              ObjectIdentifier(window) == geometry.window, ObjectIdentifier(scene) == geometry.scene,
              presentedViewController == nil else { return }
        let details = UIViewController()
        details.title = detailTitle
        details.view.backgroundColor = .systemBackground
        let close = UIAction { [weak details] _ in details?.dismiss(animated: true) }
        details.navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .done, primaryAction: close)
        let nav = UINavigationController(rootViewController: details)
        nav.modalPresentationStyle = .pageSheet
        nav.sheetPresentationController?.detents = [.medium(), .large()]
        if #available(iOS 27.0, *), let sheet = nav.sheetPresentationController {
            Self.position(sheet, using: geometry, content: surface.contentView)
        }
        present(nav, animated: true)
    }

    @available(iOS 27.0, *)
    private static func position(_ sheet: UISheetPresentationController, using geometry: HostedGeometry, content: UIView) {
        let divisions = geometry.reserved.filter { $0.kind == .division }.map(\.frame)
        // The bridge does not report an anchor for Details; do not invent one.
        // Without an observed division retain UIKit's original default.
        guard !divisions.isEmpty else { return }
        let placement = DuoSheetPlacement.resolve(divisions: divisions[...]) {
            if #available(iOS 27.1, *), content.traitCollection.verticalBarEdge == .leading {
                return .besideBar(leading: true)
            }
            return .besideBar(leading: false)
        }
        switch placement {
        case .automatic: sheet.preferredPlacement = .automatic
        case .center: sheet.preferredPlacement = .center
        case .leading: sheet.preferredPlacement = .leading
        case .trailing: sheet.preferredPlacement = .trailing
        }
    }
}

struct PrototypeTab {
    let id: String
    let title: String
    let symbol: String
}

@available(iOS 18.0, *)
@MainActor func makeDuoShell(
    tabs: [PrototypeTab], detailTitle: String,
    surface: @escaping @MainActor (String) -> any HostedSlintSurface
) -> UIViewController {
    let shell = UITabBarController()
    shell.mode = .tabSidebar
    shell.tabs = tabs.map { descriptor in
        UITab(title: descriptor.title, image: UIImage(systemName: descriptor.symbol),
              identifier: descriptor.id) { tab in
            UINavigationController(rootViewController: PolarisContentController(
                surface: surface(tab.identifier), title: tab.title,
                detailTitle: detailTitle))
        }
    }
    return shell
}
