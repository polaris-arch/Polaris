import UIKit
import UserNotifications

@MainActor
@objc(PolarisAppDelegate)
final class PolarisAppDelegate: UIResponder, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    private(set) static var ready = false

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
        let sandbox = Bundle.main.bundleIdentifier.flatMap { support?.appendingPathComponent($0).path }
        Self.ready = sandbox?.withCString { polaris_ios_start($0) } ?? polaris_ios_start(nil)
        if Self.ready {
            UNUserNotificationCenter.current().delegate = self
        } else {
            NSLog("Polaris could not initialize its iOS runtime")
        }
        return Self.ready
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification
    ) async -> UNNotificationPresentationOptions {
        polaris_ios_optional_alerts_enabled() ? [.banner, .list] : []
    }

    func application(_ application: UIApplication,
                     supportedInterfaceOrientationsFor window: UIWindow?) -> UIInterfaceOrientationMask {
        if #unavailable(iOS 26.0), let window, let owner = PolarisSceneDelegate.activeContent,
           window.rootViewController === owner {
            return UIInterfaceOrientationMask(rawValue: polaris_ios_native_orientation_mask())
        }
        let idiom = window?.traitCollection.userInterfaceIdiom ?? UIDevice.current.userInterfaceIdiom
        return idiom == .pad ? .all : .allButUpsideDown
    }
}

@MainActor
@objc(PolarisSceneDelegate)
final class PolarisSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private(set) static weak var activeContent: PolarisSceneContent?
    private static weak var waitingDelegate: PolarisSceneDelegate?
    private weak var connectedScene: UIWindowScene?
    private var content: PolarisSceneContent?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene, PolarisAppDelegate.ready, connectedScene == nil else { return }
        connectedScene = scene

        // Wait only for a known owner. The renderer can fail with a free slot.
        if Self.activeContent != nil {
            Self.waitingDelegate = self
            return
        }
        mount(in: scene)
    }

    private func mount(in scene: UIWindowScene) {
        if window != nil {
            attachContent()
            return
        }
        let window = PolarisSceneWindow(windowScene: scene)
        // Floating keyboards occlude controls without resizing the Slint canvas.
        window.keyboardLayoutGuide.followsUndockedKeyboard = true
        window.keyboardLayoutGuide.usesBottomSafeArea = false
        let content = PolarisSceneContent()
        self.window = window
        window.appActivity = { [weak content] in content?.recordActivity() }
        window.contentKey = { [weak content] key in content?.forwardContentKey(key) ?? false }
        content.retryAttachment = { [weak self] in self?.attachContent() }
        window.rootViewController = content
        attachContent()
    }

    private func attachContent() {
        guard self.content == nil, let scene = connectedScene, let window,
              let content = window.rootViewController as? PolarisSceneContent else { return }
        if Self.activeContent != nil {
            Self.waitingDelegate = self
            return
        }
        guard content.connect(in: window) else {
            window.makeKeyAndVisible()
            return
        }
        self.content = content
        Self.activeContent = content
        window.makeKeyAndVisible()
        polaris_ios_native_orientation_root(UInt(bitPattern: Unmanaged.passUnretained(content).toOpaque()))
        // A waiting scene may already have received both callbacks.
        switch scene.activationState {
        case .foregroundActive: content.activate()
        case .foregroundInactive: content.foreground()
        default: break
        }
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        guard scene === connectedScene else { return }
        content?.foreground()
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        guard scene === connectedScene else { return }
        content?.activate()
    }

    func sceneWillResignActive(_ scene: UIScene) {
        guard scene === connectedScene else { return }
        content?.suspend()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        guard scene === connectedScene else { return }
        content?.enterBackground()
    }

    func sceneDidDisconnect(_ scene: UIScene) {
        guard scene === connectedScene else { return }
        connectedScene = nil
        if Self.waitingDelegate === self { Self.waitingDelegate = nil }
        let wasOwner = content != nil && Self.activeContent === content
        if wasOwner {
            content?.disconnect()
            Self.activeContent = nil
            polaris_ios_native_orientation_root(0)
        }
        content = nil
        window = nil
        if wasOwner, let next = Self.waitingDelegate, let nextScene = next.connectedScene {
            Self.waitingDelegate = nil
            next.mount(in: nextScene)
        }
    }
}

@MainActor
private enum PolarisOptionalNotifications {
    private static var requestedPermission = false

    static func post(title: String, body: String, requiresUnlocked: Bool) {
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let status = settings.authorizationStatus
            DispatchQueue.main.async {
                guard polaris_ios_optional_alerts_enabled() else { return }
                switch status {
                case .authorized, .provisional, .ephemeral:
                    Self.deliver(title: title, body: body, requiresUnlocked: requiresUnlocked)
                case .notDetermined:
                    guard !Self.requestedPermission,
                          UIApplication.shared.applicationState == .active,
                          UIApplication.shared.isProtectedDataAvailable,
                          !polaris_ios_privacy_locked() else { return }
                    Self.requestedPermission = true
                    UNUserNotificationCenter.current().requestAuthorization(options: [.alert]) { granted, _ in
                        guard granted else { return }
                        DispatchQueue.main.async {
                            Self.deliver(title: title, body: body, requiresUnlocked: requiresUnlocked)
                        }
                    }
                case .denied:
                    return
                @unknown default:
                    return
                }
            }
        }
    }

    private static func deliver(title: String, body: String, requiresUnlocked: Bool) {
        guard polaris_ios_optional_alerts_enabled(),
              !requiresUnlocked || !polaris_ios_privacy_locked() else { return }
        let content = UNMutableNotificationContent()
        content.title = title
        content.body = body
        let request = UNNotificationRequest(identifier: UUID().uuidString, content: content, trigger: nil)
        UNUserNotificationCenter.current().add(request)
    }
}

@_cdecl("polaris_ios_post_optional_alert")
func polarisIOSPostOptionalAlert(_ title: UnsafePointer<CChar>, _ body: UnsafePointer<CChar>, _ requiresUnlocked: Bool) {
    let title = String(cString: title)
    let body = String(cString: body)
    DispatchQueue.main.async {
        PolarisOptionalNotifications.post(title: title, body: body, requiresUnlocked: requiresUnlocked)
    }
}

// Use the SDK's task layout. The sampler also runs off the main thread.
@_cdecl("polaris_ios_memory_footprint")
func polarisIOSMemoryFootprint(_ peak: UnsafeMutablePointer<UInt64>, _ resident: UnsafeMutablePointer<UInt64>) -> UInt64 {
    var info = task_vm_info_data_t()
    let capacity = MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.stride
    var count = mach_msg_type_number_t(capacity)
    let result = withUnsafeMutablePointer(to: &info) { pointer in
        pointer.withMemoryRebound(to: integer_t.self, capacity: capacity) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    guard result == KERN_SUCCESS else { return 0 }
    peak.pointee = UInt64(max(0, info.ledger_phys_footprint_peak))
    resident.pointee = info.resident_size
    return info.phys_footprint
}

// Only the UI sampler calls this entry. The asynchronous task sampler above
// must never inspect a layer or keep a view alive during a scene transition.
@_cdecl("polaris_ios_render_memory")
func polarisIOSRenderMemory(_ attachment: UInt64, _ reading: UnsafeMutablePointer<PolarisRenderMemory>) -> Bool {
    MainActor.assumeIsolated {
        guard let content = PolarisSceneDelegate.activeContent,
              let sample = content.renderMemory(for: attachment) else { return false }
        reading.pointee = sample
        return true
    }
}

@_cdecl("polaris_ios_privacy_preference_changed")
func polarisIOSPrivacyPreferenceChanged(_ attachment: UInt64) {
    DispatchQueue.main.async {
        PolarisSceneDelegate.activeContent?.privacyPreferenceChanged(attachment: attachment)
    }
}

@_cdecl("polaris_ios_app_settings_title")
func polarisIOSAppSettingsTitle(_ language: UInt8, _ context: UInt,
                                _ reply: @convention(c) (UInt, UnsafePointer<CChar>) -> Void) {
    MainActor.assumeIsolated {
        PolarisSceneContent.localized("openAppSettings", language: language).withCString { reply(context, $0) }
    }
}

@_cdecl("polaris_ios_open_app_settings")
func polarisIOSOpenAppSettings(_ attachment: UInt64, _ context: UInt,
                               _ reply: @escaping @convention(c) (UInt, Bool) -> Void) {
    DispatchQueue.main.async {
        guard let scene = PolarisSceneDelegate.activeContent else { reply(context, false); return }
        scene.openApplicationSettings(attachment: attachment) { reply(context, $0) }
    }
}

@_cdecl("polaris_ios_open_vpn_auth_url")
func polarisIOSOpenVpnAuthURL(_ attachment: UInt64, _ address: UnsafePointer<CChar>, _ context: UInt,
                              _ reply: @escaping @convention(c) (UInt, Bool) -> Void) {
    let address = String(cString: address)
    DispatchQueue.main.async {
        guard let scene = PolarisSceneDelegate.activeContent else { reply(context, false); return }
        scene.openVpnAuthURL(attachment: attachment, address: address) { reply(context, $0) }
    }
}

@_cdecl("polaris_ios_open_update_store")
func polarisIOSOpenUpdateStore(_ attachment: UInt64, _ destination: UInt8, _ appID: UInt64,
                               _ context: UInt, _ reply: @escaping @convention(c) (UInt, Bool) -> Void) {
    DispatchQueue.main.async {
        guard let scene = PolarisSceneDelegate.activeContent else { reply(context, false); return }
        scene.openUpdateStore(attachment: attachment, destination: destination, appID: appID) { reply(context, $0) }
    }
}

@_cdecl("polaris_ios_confirm_vpn_action")
func polarisIOSConfirmVpnAction(_ attachment: UInt64, _ title: UnsafePointer<CChar>,
                               _ message: UnsafePointer<CChar>, _ cancel: UnsafePointer<CChar>,
                               _ confirm: UnsafePointer<CChar>, _ destructive: Bool, _ context: UInt,
                               _ reply: @escaping @convention(c) (UInt, Bool) -> Void) {
    MainActor.assumeIsolated {
        guard let content = PolarisSceneDelegate.activeContent else { reply(context, false); return }
        content.confirmVpnAction(attachment: attachment, title: String(cString: title),
                                         message: String(cString: message), cancel: String(cString: cancel),
                                         confirm: String(cString: confirm), destructive: destructive) { reply(context, $0) }
    }
}

@MainActor
private final class PolarisSceneWindow: UIWindow {
    var appActivity: (() -> Void)?
    var contentKey: ((UIKey) -> Bool)?

    override func sendEvent(_ event: UIEvent) {
        if (event.type == .touches && event.allTouches?.contains(where: { $0.phase == .began }) == true)
            || event.type == .presses {
            appActivity?()
        }
        super.sendEvent(event)
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        // UIKit controls and the active text responder can handle presses first.
        let unhandled = presses.filter { press in
            guard let key = press.key else { return true }
            return contentKey?(key) != true
        }
        if !unhandled.isEmpty { super.pressesBegan(Set(unhandled), with: event) }
    }
}

private struct NodeSheetHeader {
    let title: String
    let cancel: String?
    let save: String?
    let canClose: Bool
    let canSave: Bool

    var isForm: Bool { save != nil }
}

@MainActor
private final class Reply {
    var privacy: ((UInt8, UInt8, UInt64) -> Void)?
    var result: ((Bool) -> Void)?
    var unlock: ((UInt8) -> Void)?
    var text: String?
    var nodeSheetHeader: NodeSheetHeader?

    var transferred: UInt { UInt(bitPattern: Unmanaged.passRetained(self).toOpaque()) }

    nonisolated static let privacyResult: @convention(c) (UInt, UInt8, UInt8, UInt64) -> Void = {
        context, mode, biometry, idleDeadline in
        DispatchQueue.main.async {
            let reply = Unmanaged<Reply>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeRetainedValue()
            reply.privacy?(mode, biometry, idleDeadline)
        }
    }

    nonisolated static let booleanResult: @convention(c) (UInt, Bool) -> Void = { context, value in
        DispatchQueue.main.async {
            let reply = Unmanaged<Reply>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeRetainedValue()
            reply.result?(value)
        }
    }

    nonisolated static let unlockResult: @convention(c) (UInt, UInt8) -> Void = { context, result in
        DispatchQueue.main.async {
            let reply = Unmanaged<Reply>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeRetainedValue()
            reply.unlock?(result)
        }
    }

    nonisolated static let textResult: @convention(c) (UInt, UnsafePointer<CChar>) -> Void = { context, text in
        MainActor.assumeIsolated {
            Unmanaged<Reply>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeUnretainedValue().text = String(cString: text)
        }
    }

    nonisolated static let nodeSheetHeaderResult: @convention(c) (UInt, UnsafePointer<CChar>,
        UnsafePointer<CChar>?, UnsafePointer<CChar>?, Bool, Bool) -> Void = {
        context, title, cancel, save, canClose, canSave in
        MainActor.assumeIsolated {
            let reply = Unmanaged<Reply>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeUnretainedValue()
            reply.nodeSheetHeader = NodeSheetHeader(title: String(cString: title),
                cancel: cancel.map { String(cString: $0) }, save: save.map { String(cString: $0) },
                canClose: canClose, canSave: canSave)
        }
    }
}

private struct PageCommand: Decodable, Equatable {
    struct Action: Codable, Equatable {
        let kind: String
        let id: String?
        let revision: String?
        let version: String?
        let stage: String?
        let list: String?
        let visit: Int32?
        let index: Int32?
        let direction: Int32?

        var symbol: String? {
            switch kind {
            case "add_routing": "plus"
            case "page": direction == -1 ? "chevron.backward" : "chevron.forward"
            case "dismiss_details": "chevron.up"
            case "pending_close": "xmark"
            case "network_scene_cancel": "xmark"
            case "network_scene_save": "checkmark"
            default: nil
            }
        }
    }

    let action: Action
    let title: String
    let detail: String
    let enabled: Bool
    let selected: Bool
}

@MainActor
final class PolarisSceneContent: UITabBarController, UITabBarControllerDelegate,
                                 UIGestureRecognizerDelegate, UIAdaptivePresentationControllerDelegate {
    private let metal = PolarisMetalContent()
    private let cover = UIView()
    private let notice = UILabel()
    private let action = UIButton(type: .system)
    private var monitor: NSObjectProtocol?
    private var protectedDataObservers: [NSObjectProtocol] = []
    private var documentTransfer: PolarisDocumentTransfer?
    private static let destinationKeys = ["Home", "Nodes", "Rules", "Connections", "Settings"]
    private static let settingsBackIdentifier = "polaris.settings.back"
    private static let pageMenuIdentifier = "polaris.page.more"
    private var pages: [UIViewController] = []
    private var tappedDestination: String?
    private var reflectingDestination = false
    private var navigations: [UINavigationController] = []
    private var settingsNavigation: UINavigationController? { navigations.last }
    private weak var pageMenuNavigation: UINavigationController?
    private var pageMenuItem: UIBarButtonItem?
    private var pendingCloseAction: PageCommand.Action?
    private var pairedPageItems: [UIBarButtonItem] = []
    private var pairedPageRows: [PageCommand] = []
    private var settingPageMenu = false
    private var homeMenuPlaced = false
    private weak var homePopover: UIViewController?
    private var homeAnchor: (bounds: CGRect, frame: CGRect)?
    @MainActor private final class NodeSheet {
        enum Phase: Equatable { case presenting, presented, dismissing }

        let card = SheetCardController()
        lazy var navigation = UINavigationController(rootViewController: card)
        let transitionCover = UIView()
        weak var dismissalPicture: UIView?
        var needsPageRefresh = false
        let source: (bounds: CGRect, x: CGFloat)?
        let pageIndex: Int
        var phase = Phase.presenting
        var interrupted = false
        var afterDismiss: (() -> Void)?
        var homeMenuRequest: UInt64?
        var height: CGFloat = 0
        var posture: [CGRect] = []
        var header: NodeSheetHeader?
        var closeButton: UIBarButtonItem?
        var cancelButton: UIBarButtonItem?
        var saveButton: UIBarButtonItem?

        init(pageIndex: Int, source: (bounds: CGRect, x: CGFloat)?) {
            self.pageIndex = pageIndex
            self.source = source
        }
    }
    private var hasDuoHinge = false
    private var pendingNodeSheet: NodeSheet?
    private var nodeSheet: NodeSheet? {
        didSet { updateTabAccessibility() }
    }
    private weak var nodeSheetExitPicture: UIView?
    private var nodePagePicture: UIView?
    private var nodePagePictureStyle: UIUserInterfaceStyle?
    private weak var nodePageVeil: UIVisualEffectView?

    fileprivate func renderMemory(for attachment: UInt64) -> PolarisRenderMemory? {
        guard attachment != 0, metal.attachment == attachment else { return nil }
        let allocated = metal.metalAllocatedBytes
        let phase: UInt8
        switch nodeSheet?.phase {
        case .presenting: phase = 2
        case .presented: phase = 3
        case .dismissing: phase = 4
        case nil: phase = pendingNodeSheet == nil ? 0 : 1
        }
        return PolarisRenderMemory(
            metal_allocated_bytes: allocated ?? 0,
            metal_available: allocated != nil,
            sheet_phase: phase,
            sheet_page: Int32((nodeSheet ?? pendingNodeSheet)?.pageIndex ?? -1),
            // A restored sheet or a theme change can leave only the page fill.
            page_container: nodePagePicture != nil,
            page_snapshot: nodePagePicture?.subviews.isEmpty == false,
            transition_picture: nodeSheet?.transitionCover.subviews.isEmpty == false,
            exit_picture: nodeSheetExitPicture != nil || nodeSheet?.dismissalPicture != nil
        )
    }

    private var nodePageBlur: UIViewPropertyAnimator?
    private var restoreNodeSheet = false
    // The system rail and the Slint page share one canvas, including during host changes.
    private static let pageFill = UIColor(named: "LaunchSurface") ?? .systemBackground
    private static let nodeSheetFill = UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 19 / 255.0, green: 26 / 255.0, blue: 34 / 255.0, alpha: 1)
            : UIColor(red: 252 / 255.0, green: 253 / 255.0, blue: 1, alpha: 1)
    }
    // The reading pane can begin inside the screen, next to the rail or hinge.
    private lazy var detailBackGesture: UIPanGestureRecognizer = {
        let gesture = UIPanGestureRecognizer(target: self, action: #selector(completeDetailBack(_:)))
        gesture.maximumNumberOfTouches = 1
        gesture.delegate = self
        return gesture
    }()
    private var detailBack: (scope: UInt8, epoch: UInt64)?
    private var nativeBack: UIBarButtonItem?
    private var settingNativeBack = false
    private var contentConstraints: [NSLayoutConstraint] = []
    private lazy var dockedKeyboardBottom: NSLayoutConstraint = {
        let constraint = metal.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor)
        constraint.priority = .defaultHigh
        return constraint
    }()
    private var guideLeft: NSLayoutConstraint?
    private var guideRight: NSLayoutConstraint?
    private var active = false
    private var foregroundPrepared = false
    private enum Privacy: UInt8 { case unknown, open, password, system }

    private var currentMode: Privacy = .unknown
    private var generation: UInt64 = 0
    private var authAttempt: UInt64?
    private var promptedSystem = false
    private var lastAuthAttempt: UInt64 = 0
    private var privacyFeedback: UInt8 = 0
    private var protectedDataUnavailable = false
    private var readyFrame: Bool { metal.presented }
    private var quickConnectFrameRetry = false
    private var idleTimer: Timer?
    private let appearance = SceneAppearanceObservation()
    private var appliedAppearance: PolarisSlintAppearance?
    private var language: UInt8 = 1
    var retryAttachment: (() -> Void)?

    private var id: UInt64 { metal.attachment }

    private var protectedDataAvailable: Bool {
        !protectedDataUnavailable && UIApplication.shared.isProtectedDataAvailable
    }

    private var contentIsUnlocked: Bool {
        active && currentMode == .open && protectedDataAvailable && !polaris_ios_privacy_locked()
    }

    private var canInteractWithApp: Bool { cover.isHidden && contentIsUnlocked }

    private var canSelectDestination: Bool {
        guard let window = view.window else { return false }
        return canInteractWithApp && pageAcceptsInput
            && ViewportGeometry.keyboardVisibleBottom(in: view.bounds,
                keyboardFrame: view.convert(window.keyboardLayoutGuide.layoutFrame, from: window)) == view.bounds.height
            && polaris_ios_surface_destination_allowed(id)
    }

    private weak var vpnActionAlert: UIAlertController?
    private var vpnActionReply: ((Bool) -> Void)?

    func confirmVpnAction(attachment: UInt64, title: String, message: String,
                                  cancel: String, confirm: String, destructive: Bool, reply: @escaping (Bool) -> Void) {
        // A speed test can request consent after the grid closes in Slint but
        // before UIKit finishes dismissing its sheet. Keep the same request.
        if let sheet = nodeSheet, !sheet.interrupted, sheet.afterDismiss == nil,
           attachment == id, canInteractWithApp, vpnActionReply == nil,
           polaris_ios_surface_node_sheet_height(id) == 0 {
            let token = generation
            sheet.afterDismiss = { [weak self] in
                guard let self, self.generation == token, polaris_ios_surface_selected_page(attachment) == 1 else {
                    reply(false)
                    return
                }
                self.confirmVpnAction(attachment: attachment, title: title, message: message,
                                      cancel: cancel, confirm: confirm, destructive: destructive, reply: reply)
            }
            return
        }
        guard attachment == id, canPresentPolarisDocument, vpnActionReply == nil else {
            reply(false)
            return
        }
        metal.finishComposition()
        let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: cancel, style: .cancel) { [weak self] _ in
            self?.finishVpnAction(confirmed: false)
        })
        alert.addAction(UIAlertAction(title: confirm, style: destructive ? .destructive : .default) { [weak self] _ in
            self?.finishVpnAction(confirmed: true)
        })
        vpnActionReply = reply
        vpnActionAlert = alert
        // UIKit owns the alert presentation delegate. Actions and scene teardown finish the request.
        present(alert, animated: true)
    }

    private func finishVpnAction(confirmed: Bool, dismiss: Bool = false) {
        let reply = vpnActionReply
        vpnActionReply = nil
        if dismiss { vpnActionAlert?.dismiss(animated: false) }
        vpnActionAlert = nil
        reply?(confirmed && canInteractWithApp)
    }

    var canPresentPolarisDocument: Bool {
        canInteractWithApp && viewIfLoaded?.window?.isKeyWindow == true && presentedViewController == nil
    }

    func presentPolarisDocument(attachment: UInt64, operation: PolarisDocumentOperation, path: String,
                                byteLimit: UInt64, context: UInt, reply: @escaping PolarisDocumentReply) {
        let nodePickerHost = operation == .subscription && nodeSheetAcceptsInput ? nodeSheet?.navigation : nil
        guard attachment == id, attachment != 0, (canPresentPolarisDocument || nodePickerHost != nil),
              documentTransfer == nil else {
            reply(context, 4, nil)
            return
        }
        metal.finishComposition()
        let transfer = PolarisDocumentTransfer(operation: operation, path: path, byteLimit: byteLimit,
                                               context: context, reply: reply) { [weak self] in
            self?.documentTransfer = nil
        }
        documentTransfer = transfer
        transfer.show(in: self, presenter: nodePickerHost)
    }

    @available(iOS 26.0, *)
    override var prefersInterfaceOrientationLocked: Bool {
        self === PolarisSceneDelegate.activeContent && polaris_ios_native_orientation_locked()
    }

    override var supportedInterfaceOrientations: UIInterfaceOrientationMask {
        if #available(iOS 26.0, *) { return super.supportedInterfaceOrientations }
        guard self === PolarisSceneDelegate.activeContent else { return super.supportedInterfaceOrientations }
        return UIInterfaceOrientationMask(rawValue: polaris_ios_native_orientation_mask())
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        delegate = self
        view.backgroundColor = Self.pageFill
        // Match the current mobile destination inventory and order.
        let icons = ["house", "server.rack", "arrow.triangle.branch", "waveform.path.ecg", "gearshape"]
        pages = icons.enumerated().map { index, symbol in
            let page = UIViewController()
            page.view.backgroundColor = Self.pageFill
            page.tabBarItem = UITabBarItem(title: nil, image: UIImage(systemName: symbol), tag: index)
            return page
        }
        if #available(iOS 27.0, *) {
            navigations = pages.map { page in
                let navigation = UINavigationController(rootViewController: page)
                navigation.setNavigationBarHidden(true, animated: false)
                return navigation
            }
            let destinations = Self.destinationKeys.enumerated().map { index, key in
                let page = pages[index]
                let host = navigations[index]
                return UITab(title: localized("nav" + key), image: page.tabBarItem.image,
                             identifier: key) { _ in host }
            }
            if #available(iOS 27.1, *) {
                registerForTraitChanges(UITraitCollection.systemTraitsAffectingVerticalBarEdge) { (host: PolarisSceneContent, _) in
                    host.invalidateSystemPosture()
                }
                view.addInteraction(UIHingeInteraction { [weak self] _, update in
                    // The reserved division can change while the window keeps its bounds.
                    self?.hasDuoHinge = update.hinge != nil
                    self?.metal.tracksSheetPresses = update.hinge != nil
                    self?.invalidateSystemPosture()
                })
            }
            setTabs(destinations, animated: false)
            selectedTab = destinations.first
        } else {
            viewControllers = pages
        }
        view.keyboardLayoutGuide.followsUndockedKeyboard = false
        view.keyboardLayoutGuide.usesBottomSafeArea = false
        metal.addGestureRecognizer(detailBackGesture)
        configureCover()
        metal.onWindowAttached = { [weak self] in self?.view.setNeedsLayout() }
        metal.shouldDrawContent = { [weak self] in self?.prepareNodeSheetFrame() ?? false }
        metal.onFirstFrame = { [weak self] in self?.firstContentFrame() }
        metal.onFrame = { [weak self] in self?.framePresented() }
        metal.onReduceMotion = { [weak self] in self?.clearNodeSheetExitPicture() }
        metal.onFailure = { [weak self] in self?.surfaceFailed() }
        metal.contentAdmission = { [weak self] in
            guard let self else { return false }
            return self.pageAcceptsInput || (self.nodeSheetAcceptsInput && self.nodeSheet?.needsPageRefresh != true)
        }
        moveContent(to: pages.first)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        updateCoverGuide()
        updateContentGuide()
        if #available(iOS 27.1, *), let nodeSheet, !nodeSheet.interrupted,
           nodeSheet.height > 0, nodeSheet.phase != .dismissing {
            placeNodeSheet(nodeSheet, height: nodeSheet.height)
        }
        metal.sceneDidLayout()
        updatePageCommands()
    }

    override func viewWillTransition(to size: CGSize, with coordinator: any UIViewControllerTransitionCoordinator) {
        super.viewWillTransition(to: size, with: coordinator)
        clearNodeSheetExitPicture()
    }

    private func invalidateSystemPosture() {
        clearNodeSheetExitPicture()
        homeAnchor = nil
        homePopover?.dismiss(animated: false)
        detailBack = nil
        metal.systemPostureDidChange()
        view.setNeedsLayout()
    }

    private func configureCover() {
        cover.backgroundColor = Self.pageFill
        cover.layoutMargins = .zero
        cover.translatesAutoresizingMaskIntoConstraints = false
        cover.accessibilityViewIsModal = true
        view.addSubview(cover)
        NSLayoutConstraint.activate([
            cover.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            cover.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            cover.topAnchor.constraint(equalTo: view.topAnchor),
            cover.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])

        notice.font = .preferredFont(forTextStyle: .headline)
        notice.adjustsFontForContentSizeCategory = true
        notice.textAlignment = .center
        notice.numberOfLines = 0
        action.addTarget(self, action: #selector(retryCover), for: .touchUpInside)
        let controls = UIStackView(arrangedSubviews: [notice, action])
        controls.axis = .vertical
        controls.spacing = 12
        controls.translatesAutoresizingMaskIntoConstraints = false
        cover.addSubview(controls)
        let guide = cover.layoutMarginsGuide
        let centered = controls.centerYAnchor.constraint(equalTo: guide.centerYAnchor)
        centered.priority = .defaultHigh
        NSLayoutConstraint.activate([
            centered,
            controls.centerXAnchor.constraint(equalTo: guide.centerXAnchor),
            controls.leadingAnchor.constraint(greaterThanOrEqualTo: guide.leadingAnchor, constant: 24),
            controls.trailingAnchor.constraint(lessThanOrEqualTo: guide.trailingAnchor, constant: -24),
            controls.topAnchor.constraint(greaterThanOrEqualTo: guide.topAnchor, constant: 16),
            controls.bottomAnchor.constraint(lessThanOrEqualTo: guide.bottomAnchor, constant: -16),
            controls.widthAnchor.constraint(lessThanOrEqualToConstant: 420),
        ])
        showCover()
    }

    // Keep the whole window covered even when Metal cannot attach. Only the
    // message and retry action move into the unobstructed reading pane.
    private func updateCoverGuide() {
        guard !cover.isHidden, !cover.bounds.isEmpty, let window = cover.window else { return }
        let safe = cover.safeAreaLayoutGuide.layoutFrame
        var regions = ActiveReservedViewportRegion.capture(in: cover)
        let keyboard = cover.convert(window.keyboardLayoutGuide.layoutFrame, from: window)
        // A horizontal fold must not select a larger pane already hidden by the keyboard.
        if !keyboard.isEmpty {
            regions.insert(.init(kind: .occlusion, frame: keyboard), at: 0)
        }
        let layout = ViewportGeometry.contentPanes(in: safe, avoiding: regions,
            leftToRight: cover.effectiveUserInterfaceLayoutDirection != .rightToLeft)
        guard let pane = layout.reading, !pane.insetBy(dx: 24, dy: 16).isEmpty else {
            if cover.layoutMargins != .zero { cover.layoutMargins = .zero }
            return
        }
        let margins = UIEdgeInsets(top: pane.minY - cover.bounds.minY, left: pane.minX - cover.bounds.minX,
                                   bottom: cover.bounds.maxY - pane.maxY, right: cover.bounds.maxX - pane.maxX)
        if cover.layoutMargins != margins { cover.layoutMargins = margins }
    }

    func connect(in window: UIWindow) -> Bool {
        loadViewIfNeeded()
        guard metal.connect() else {
            showCover(retry: true)
            return false
        }
        refreshAppearance(startupWindow: window)
        let context = UInt(bitPattern: Unmanaged.passUnretained(self).toOpaque())
        polaris_ios_privacy_bind(id, context, Self.curtainSubmitted)
        let center = NotificationCenter.default
        protectedDataObservers = [
            center.addObserver(forName: UIApplication.protectedDataWillBecomeUnavailableNotification, object: nil, queue: .main) {
                [weak self] _ in MainActor.assumeIsolated { self?.protectedDataLost() }
            },
            center.addObserver(forName: UIApplication.protectedDataDidBecomeAvailableNotification, object: nil, queue: .main) {
                [weak self] _ in MainActor.assumeIsolated {
                    self?.protectedDataUnavailable = false
                    self?.readPrivacy()
                }
            },
        ]
        monitor = NotificationCenter.default.addObserver(forName: QuickConnectRequest.notification, object: nil, queue: .main) {
            [weak self] _ in MainActor.assumeIsolated { self?.deliverQuickConnect() }
        }
        return true
    }

    func foreground() {
        guard id != 0, !foregroundPrepared else { return }
        foregroundPrepared = true
        refreshNodePageBlur()
        polaris_ios_scene_activity(id, 1)
    }

    func forwardContentKey(_ key: UIKey) -> Bool {
        if nodeSheetAcceptsInput { return metal.forwardHardwareKey(key) }
        if key.keyCode == .keyboardEscape, key.modifierFlags.isEmpty {
            if let alert = vpnActionAlert, presentedViewController === alert {
                finishVpnAction(confirmed: false, dismiss: true)
                return true
            }
            if presentedViewController == nil, let action = pendingCloseAction, performPendingClose(action) {
                return true
            }
        }
        guard presentedViewController == nil else { return false }
        return metal.forwardHardwareKey(key)
    }

    func activate() {
        guard id != 0, !active else { return }
        // An interruption can end without another willEnterForeground callback.
        foreground()
        active = true
        polaris_ios_scene_activity(id, 2)
        refreshAppearance(force: true)
        appearance.observe(view.window?.windowScene) { [weak self] _ in self?.refreshAppearance(force: true) }
        if cover.isHidden,
           !protectedDataAvailable || (currentMode == .open && polaris_ios_privacy_protected()) {
            showCover()
        }
        metal.setActive(true)
        readPrivacy()
    }

    func enterBackground() {
        suspend(background: true)
        // A disconnect also tears down input, but only UIKit confirms background entry.
        polaris_ios_scene_activity(id, 3)
    }

    func suspend(background: Bool = false) {
        clearNodeSheetExitPicture()
        detailBack = nil
        if nodeSheetAcceptsInput { metal.finishComposition() }
        if background {
            if authAttempt == nil { promptedSystem = false }
            polaris_ios_privacy_invalidate(id)
            finishVpnAction(confirmed: false, dismiss: true)
            documentTransfer?.interrupt()
            authAttempt = nil
            privacyFeedback = 0
            if currentMode != .open || polaris_ios_privacy_protected() { showCover() }
        }
        guard foregroundPrepared else { return }
        if active {
            active = false
            tappedDestination = nil
            if pendingCloseAction != nil { clearPageMenuNavigation() }
            generation &+= 1
            idleTimer?.invalidate()
            idleTimer = nil
            // The system may deactivate the scene to show its own prompt.
            // In that case only the lock screen was visible already.
            if currentMode != .system || authAttempt == nil {
                if currentMode != .open || polaris_ios_privacy_protected() { showCover() }
            }
            metal.setActive(false)
        }
        foregroundPrepared = false
        polaris_ios_scene_activity(id, 0)
    }

    func disconnect() {
        interruptNodeSheet()
        suspend(background: true)
        appearance.stop()
        for observer in protectedDataObservers { NotificationCenter.default.removeObserver(observer) }
        protectedDataObservers.removeAll()
        if let monitor { NotificationCenter.default.removeObserver(monitor) }
        monitor = nil
        metal.disconnect()
    }

    func tabBarController(_ tabBarController: UITabBarController,
                          shouldSelect viewController: UIViewController) -> Bool {
        if reflectingDestination { return canInteractWithApp }
        guard canSelectDestination else { return false }
        if #available(iOS 27.0, *) { return true }
        if viewController === selectedViewController {
            if let index = pages.firstIndex(where: { $0 === viewController }) {
                polaris_ios_surface_reselect_destination(id, UInt8(index))
            }
            return false
        }
        return true
    }

    func tabBarController(_ tabBarController: UITabBarController, didSelect viewController: UIViewController) {
        if #available(iOS 27.0, *) { return }
        guard canInteractWithApp, !reflectingDestination,
              let index = pages.firstIndex(where: { $0 === viewController }) else { return }
        selectDestination(index)
    }

    func tabBarController(_ tabBarController: UITabBarController, shouldSelectTab tab: UITab) -> Bool {
        guard #available(iOS 27.0, *) else {
            guard let page = tab.viewController else { return canSelectDestination }
            return self.tabBarController(tabBarController, shouldSelect: page)
        }
        guard canInteractWithApp else { return false }
        if reflectingDestination { return Self.destinationKeys.contains(tab.identifier) }
        if #available(iOS 27.1, *) {
            if tab.identifier == Self.settingsBackIdentifier {
                if tab.hasVisiblePlacement { performSettingsBack() }
                return false
            }
            if tab.identifier == Self.pageMenuIdentifier {
                if tab.hasVisiblePlacement { showPageMenu() }
                return false
            }
        }
        guard canSelectDestination,
              let index = Self.destinationKeys.firstIndex(of: tab.identifier) else { return false }
        if tab === selectedTab {
            polaris_ios_surface_reselect_destination(id, UInt8(index))
            return false
        }
        tappedDestination = tab.identifier
        return true
    }

    func tabBarController(_ tabBarController: UITabBarController,
                          didSelectTab tab: UITab, previousTab: UITab?) {
        guard #available(iOS 27.0, *) else {
            if let page = tab.viewController { self.tabBarController(tabBarController, didSelect: page) }
            return
        }
        guard canInteractWithApp, !reflectingDestination, tappedDestination == tab.identifier,
              let index = Self.destinationKeys.firstIndex(of: tab.identifier) else { return }
        tappedDestination = nil
        selectDestination(index)
    }

    private func selectDestination(_ index: Int) {
        guard canSelectDestination else {
            reflectSelectedDestination()
            return
        }
        metal.finishComposition()
        polaris_ios_surface_navigate(id, UInt8(index))
        reflectSelectedDestination()
        updatePageCommands()
    }

    /// The Rust page can change after a rule hit, a connection detail, or
    /// Settings navigation. Show its native destination without asking Rust
    /// to navigate again and resetting that page's focus or selection.
    private func reflectSelectedDestination() {
        guard canInteractWithApp, !reflectingDestination, nodeSheet == nil || returningToPage else { return }
        // Slint owns the compact dock and the app rail. Changing a hidden
        // UIKit tab detaches the Metal view in the middle of presenting a frame.
        if metal.compactDock, isTabBarHidden, metal.window != nil { return }
        let route = Int(polaris_ios_surface_selected_page(id))
        let index = route == 5 ? 3 : route
        guard pages.indices.contains(index) else { return }
        reflectingDestination = true
        defer { reflectingDestination = false }
        tappedDestination = nil
        if #available(iOS 27.0, *) {
            if let target = tab(forIdentifier: Self.destinationKeys[index]), selectedTab !== target {
                selectedTab = target
            }
        } else if selectedIndex != index {
            selectedIndex = index
        }
        moveContent(to: pages[index])
    }

    private func moveContent(to controller: UIViewController?) {
        guard let page = controller?.view, metal.superview !== page else { return }
        if controller !== pages.first { clearNodeSheetExitPicture() }
        if nodeSheet?.phase != .presented { metal.finishComposition() }
        dockedKeyboardBottom.isActive = false
        NSLayoutConstraint.deactivate(contentConstraints)
        page.addSubview(metal)
        metal.translatesAutoresizingMaskIntoConstraints = false
        let safe = page.safeAreaLayoutGuide
        let left = metal.leftAnchor.constraint(equalTo: safe.leftAnchor)
        let right = metal.rightAnchor.constraint(equalTo: safe.rightAnchor)
        // The scrollport can paint behind UIKit. Only the interactive content
        // is inset by the page guide. A docked keyboard still shortens the view.
        let lowerLimit = metal.bottomAnchor.constraint(lessThanOrEqualTo: page.bottomAnchor)
        let bottom = metal.bottomAnchor.constraint(equalTo: page.bottomAnchor)
        bottom.priority = .defaultLow
        guideLeft = left
        guideRight = right
        metal.pageContent = nil
        contentConstraints = [left, right, lowerLimit, bottom,
                              metal.topAnchor.constraint(equalTo: page.topAnchor)]
        updateContentGuide()
        NSLayoutConstraint.activate(contentConstraints)
    }

    private func updateContentGuide() {
        guard let page = metal.superview, let window = page.window, window === view.window,
              nodeSheet?.card.slot !== page, metal.isDescendant(of: view) else { return }
        // The tab's keyboard guide can collapse at the top during a rotation.
        // Use the scene's docked guide once the selected page shares its hierarchy.
        if !dockedKeyboardBottom.isActive { dockedKeyboardBottom.isActive = true }
        // UIKit keeps the selected destination while a flat phone draws its
        // own capsule and independent action along the portrait bottom edge.
        let bounds = window.bounds
        let regions = ActiveReservedViewportRegion.capture(in: page)
        // UIKit can publish the sensor housing after the first layout. An
        // occlusion ending at the top safe inset doesn't divide the content.
        // Use the window safe area so hiding the tab bar cannot change the test.
        let safeWindow = page.convert(window.safeAreaLayoutGuide.layoutFrame, from: window)
        let ordinaryPhone = traitCollection.userInterfaceIdiom == .phone && !bounds.isEmpty && !hasDuoHinge &&
            !regions.contains { $0.kind == .division || !$0.frame.intersection(safeWindow).isEmpty }
        var phoneRailSide: Int8 = 0
        if ordinaryPhone, traitCollection.verticalSizeClass == .compact,
           bounds.width >= bounds.height * 4 / 3, safeWindow.width >= 320 + 64 {
            var usesUIKitRail = false
            if #available(iOS 27.1, *) {
                usesUIKitRail = traitCollection.verticalBarEdge == .leading || traitCollection.verticalBarEdge == .trailing
            }
            if !usesUIKitRail, let scene = window.windowScene {
                let orientation: UIInterfaceOrientation
                if #available(iOS 26.0, *) { orientation = scene.effectiveGeometry.interfaceOrientation }
                else { orientation = scene.interfaceOrientation }
                switch orientation {
                case .landscapeLeft: phoneRailSide = -1
                case .landscapeRight: phoneRailSide = 1
                default: break
                }
            }
        }
        let appNavigationRail = ViewportGeometry.appNavigationRail(in: bounds,
            tablet: traitCollection.userInterfaceIdiom == .pad,
            compactPhone: ordinaryPhone && bounds.width < 600 && bounds.height >= bounds.width,
            phoneRailSide: phoneRailSide)
        let compact = appNavigationRail != nil
        let railSide = appNavigationRail ?? 0
        if isTabBarHidden != compact { setTabBarHidden(compact, animated: false) }
        metal.compactDock = compact
        metal.appRailSide = railSide
        let safe = page.safeAreaLayoutGuide.layoutFrame
        var unobscured = safe
        if #available(iOS 27.0, *), let source = contentLayoutGuide.owningView, source.window === window {
            let area = page.convert(contentLayoutGuide.layoutFrame, from: source).intersection(page.bounds)
            unobscured = safe.intersection(area)
            // Status items stay in the rail. The page still reaches the
            // opposite screen corner, including when the rail mirrors in RTL.
            if #available(iOS 27.1, *), !compact, !unobscured.isEmpty,
               traitCollection.verticalBarEdge == .leading || traitCollection.verticalBarEdge == .trailing {
                let leadingIsLeft = page.effectiveUserInterfaceLayoutDirection == .leftToRight
                let railOnLeft = (traitCollection.verticalBarEdge == .leading) == leadingIsLeft
                let sides = window.edgeInsets(for: .safeArea(cornerAdaptation: .horizontal))
                let corner = min(window.edgeInsets(for: .safeArea(cornerAdaptation: .vertical)).top,
                                 railOnLeft ? sides.right : sides.left)
                let cornerTop = CGPoint(x: window.bounds.midX, y: window.bounds.minY + corner)
                let top = max(area.minY, safeWindow.minY, page.convert(cornerTop, from: window).y)
                unobscured.size.height = max(0, unobscured.maxY - top)
                unobscured.origin.y = top
            }
        }
        // UIKit can temporarily report an empty guide during a fold or tab
        // move. Wait for attached geometry before replacing these constraints.
        guard !unobscured.isEmpty, !unobscured.isInfinite else { return }
        // The phone rail reserves its own strip opposite the sensor housing.
        // The iPad rail stays inside the window's measured safe area.
        if phoneRailSide != 0 {
            let left = phoneRailSide < 0 ? page.bounds.minX : unobscured.minX
            let right = phoneRailSide > 0 ? page.bounds.maxX : unobscured.maxX
            unobscured = CGRect(x: left, y: unobscured.minY,
                                width: right - left, height: unobscured.height)
        }
        metal.pageContent = unobscured
        // Center sheets on the entire window while keeping the app rail and
        // reading pane clear of system occlusion.
        let surface = railSide == 0 ? unobscured : page.bounds
        let offsets = [(guideLeft, surface.minX - safe.minX),
                       (guideRight, surface.maxX - safe.maxX)]
        for (constraint, offset) in offsets where constraint?.constant != offset {
            constraint?.constant = offset
        }
    }

    private func updateSettingsBack() {
        guard #available(iOS 27.1, *), !settingNativeBack else { return }
        settingNativeBack = true
        defer { settingNativeBack = false }
        guard !metal.compactDock, canInteractWithApp, selectedTab?.identifier == Self.destinationKeys.last,
              polaris_ios_surface_has_settings_back(id) else {
            removeSettingsBack()
            return
        }
        guard let navigation = settingsNavigation, let page = navigation.topViewController?.viewIfLoaded,
              let window = page.window, window === view.window, metal.superview === page else {
            // Replacing the tabs can temporarily detach the selected settings page.
            // Keep its companion while UIKit reattaches the page.
            polaris_ios_surface_set_settings_back(id, false)
            return
        }

        let title = localized("navBack")
        let edge = traitCollection.verticalBarEdge
        let safe = page.safeAreaLayoutGuide.layoutFrame
        // In a narrow window, a sixth tab sends Settings to UIKit's More list.
        if edge == .leading || edge == .trailing || safe.width < 600 {
            setCompanion(nil, identifier: Self.settingsBackIdentifier)
            if nativeBack == nil {
                let item = UIBarButtonItem(title: title, image: UIImage(systemName: "chevron.backward"),
                                           primaryAction: UIAction { [weak self] _ in self?.performSettingsBack() })
                item.axisBehavior = .verticalPreferred
                item.isEnabled = false
                pages[4].navigationItem.setLeftBarButton(item, animated: false)
                nativeBack = item
            }
            nativeBack?.accessibilityLabel = title
            if navigation.isNavigationBarHidden { navigation.setNavigationBarHidden(false, animated: false) }
            navigation.navigationBar.layoutIfNeeded()
            let frame = nativeBack?.frame(in: page) ?? .zero
            let visible = navigation.navigationBar.window === window && !frame.isEmpty && !frame.isInfinite &&
                !ActiveReservedViewportRegion.capture(in: page).contains(where: { $0.frame.intersects(frame) })
            if nativeBack?.isEnabled != visible { nativeBack?.isEnabled = visible }
            polaris_ios_surface_set_settings_back(id, visible)
            return
        }

        clearBackNavigationBar()
        let tapTarget: CGFloat = 48
        let band = CGRect(x: safe.minX, y: safe.maxY - tapTarget, width: safe.width, height: tapTarget)
        // Match the supported native bottom-slot admission. The system must also
        // confirm placement after rearranging the tabs.
        guard traitCollection.userInterfaceIdiom == .phone, window.bounds.width <= window.bounds.height,
              safe.width >= 296, safe.height >= tapTarget,
              !ActiveReservedViewportRegion.capture(in: page).contains(where: { $0.frame.intersects(band) }) else {
            removeSettingsBack()
            return
        }
        let companion = tab(forIdentifier: Self.settingsBackIdentifier) ?? UITab(
            title: title, image: UIImage(systemName: "chevron.backward"),
            identifier: Self.settingsBackIdentifier) { _ in UIViewController() }
        if companion.title != title { companion.title = title }
        setCompanion(companion, identifier: Self.settingsBackIdentifier)
        polaris_ios_surface_set_settings_back(id, companion.hasVisiblePlacement)
    }

    @available(iOS 27.1, *)
    private func setCompanion(_ companion: UITab?, identifier: String) {
        let old = tab(forIdentifier: identifier)
        guard old !== companion else { return }
        let selection = selectedTab
        var destinations = tabs.filter { $0.identifier != identifier }
        if let companion { destinations.append(companion) }
        if companion == nil && prominentTabIdentifier == identifier {
            setProminentTabIdentifier(nil, animated: false)
        }
        setTabs(destinations, animated: false)
        if let companion { setProminentTabIdentifier(companion.identifier, animated: false) }
        if let selection, selection.identifier != identifier, selectedTab !== selection {
            selectedTab = selection
        }
        view.setNeedsLayout()
    }

    private func clearBackNavigationBar() {
        guard nativeBack != nil else { return }
        nativeBack = nil
        if pageMenuNavigation !== settingsNavigation {
            settingsNavigation?.setNavigationBarHidden(true, animated: false)
        }
        pages[4].navigationItem.setLeftBarButton(nil, animated: false)
    }

    @available(iOS 27.1, *)
    private func removeSettingsBack() {
        polaris_ios_surface_set_settings_back(id, false)
        clearBackNavigationBar()
        setCompanion(nil, identifier: Self.settingsBackIdentifier)
    }

    private func performSettingsBack() {
        guard canInteractWithApp, metal.superview === pages[4].viewIfLoaded else { return }
        metal.finishComposition()
        if polaris_ios_surface_settings_back(id) { updateSettingsBack() }
    }

    private var allowsDetailBack: Bool {
        if presentedViewController == nil { return canInteractWithApp }
        return nodeSheet?.pageIndex == 2 && nodeSheetAcceptsInput
    }

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        guard gestureRecognizer === detailBackGesture else { return true }
        detailBack = nil
        guard allowsDetailBack,
              let epoch = metal.detailBackStartEpoch(at: touch.location(in: metal)) else { return false }
        let scope = polaris_ios_surface_detail_back_scope(id)
        guard scope != 0 else { return false }
        detailBack = (scope, epoch)
        return true
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard gestureRecognizer === detailBackGesture else { return true }
        guard let detailBack, metal.detailBackEpoch == detailBack.epoch,
              detailBack.scope == polaris_ios_surface_detail_back_scope(id) else { return false }
        let speed = detailBackGesture.velocity(in: metal)
        let inward = language == 4 ? -speed.x : speed.x
        return inward > abs(speed.y)
    }

    @objc private func completeDetailBack(_ gesture: UIPanGestureRecognizer) {
        switch gesture.state {
        case .cancelled, .failed:
            detailBack = nil
        case .ended:
            let back = detailBack
            detailBack = nil
            let offset = gesture.translation(in: metal)
            let inward = language == 4 ? -offset.x : offset.x
            guard let back, allowsDetailBack, metal.detailBackEpoch == back.epoch,
                  inward >= 72, inward >= 1.5 * abs(offset.y),
                  polaris_ios_surface_detail_back(id, back.scope) else { return }
            reflectSelectedDestination()
            updatePageCommands()
        default:
            break
        }
    }

    private func updateTabAccessibility() {
        // The vertical rail lives outside tabBar. A UIKit sheet has its own
        // presentation container; a Slint dialog lives in the selected page.
        let presenting = cover.isHidden && nodeSheet != nil && !returningToPage
        if view.accessibilityElementsHidden != presenting { view.accessibilityElementsHidden = presenting }
        let scope: UIView?
        if !cover.isHidden {
            scope = cover
        } else if !tabBar.isUserInteractionEnabled || !polaris_ios_surface_destination_allowed(id) {
            scope = selectedViewController?.viewIfLoaded
        } else {
            scope = nil
        }
        if (view.accessibilityElements?.first as? UIView) !== scope {
            view.accessibilityElements = scope.map { [$0] }
        }
    }

    private func updatePageCommands() {
        if canInteractWithApp {
            // Keep UIKit's layout guide stable while the Slint sheet covers the bar.
            let covered = !hasDuoHinge && polaris_ios_surface_node_sheet_height(id) != 0
            metal.sheetCoversTabBar = covered
            let blocked = covered || polaris_ios_surface_network_card_open(id)
            let opacity: CGFloat = covered ? 0 : 1
            if tabBar.alpha != opacity { tabBar.alpha = opacity }
            if tabBar.isUserInteractionEnabled == blocked { tabBar.isUserInteractionEnabled = !blocked }
        }
        updateTabAccessibility()
        updateHomeTabBadge()
        updateSettingsBack()
        updatePageMenu()
    }

    private func updateHomeTabBadge() {
        let state = canInteractWithApp ? polaris_ios_surface_home_badge(id) : 0
        let badge: String? = switch state {
        case 1: "✓"
        case 2: "!"
        default: nil
        }
        if #available(iOS 27.0, *) {
            if let home = tab(forIdentifier: Self.destinationKeys[0]), home.badgeValue != badge {
                home.badgeValue = badge
            }
        } else if let home = pages.first?.tabBarItem, home.badgeValue != badge {
            home.badgeValue = badge
        }
    }

    private func pageMenuTitle(for route: UInt8) -> String {
        localized(route == 0 ? "navRoutingStrategy" : "navMore")
    }

    private func updatePageMenu() {
        guard #available(iOS 27.1, *), !settingPageMenu else { return }
        let route = polaris_ios_surface_selected_page(id)
        let isHome = route == 0
        // The picker borrows the Metal view, not the page's routing button.
        // Keep its placement until the page is back to avoid a frame of inline controls.
        let refreshingHome = isHome && nodeSheet?.phase == .presented && metal.superview === pages[0].viewIfLoaded
        if !refreshingHome, isHome, hasDuoHinge, homeMenuPlaced, canInteractWithApp,
           (nodeSheet?.pageIndex == 0 && !returningToPage) || polaris_ios_surface_node_sheet_height(id) != 0 {
            return
        }
        settingPageMenu = true
        var visibleLauncher = false
        var placedNetworkCard = false
        let menuReady = polaris_ios_page_menu_available(id)
        defer {
            let source = visibleLauncher ?
                homeAnchor?.frame ?? pageMenuItem?.frame(in: view) ?? tab(forIdentifier: Self.pageMenuIdentifier)?.frame(in: view) : nil
            let rect = source.map { metal.convert($0, from: view) } ?? .zero
            let anchor = PolarisSlintRect(x: Float(rect.minX), y: Float(rect.minY),
                                         width: Float(rect.width), height: Float(rect.height))
            let placed = polaris_ios_surface_set_page_menu(id, anchor)
            let home = placed && isHome
            if home != homeMenuPlaced {
                homeMenuPlaced = home
                // The first frame may still contain the inline mode selector.
                if !cover.isHidden && readyFrame && currentMode == .open {
                    metal.waitForNextFrame()
                }
            }
            if !placedNetworkCard { _ = polaris_ios_surface_set_network_card_actions(id, false) }
            settingPageMenu = false
        }
        let pageCommands = refreshingHome || polaris_ios_surface_destination_allowed(id)
        // On compact phones Appearance already exposes the same system action.
        // Installing a second toolbar here changes the safe area on every return.
        let appSettings = pageCommands && !metal.compactDock && canOpenAppSettings
        // Establish where the Home selector belongs before its live options arrive.
        // The first frame containing modes must already know who draws the control.
        guard metal.appRailSide == 0, contentIsUnlocked, cover.isHidden || isHome,
              appSettings || menuReady || (isHome && pageCommands),
              let navigation = selectedTab?.viewController as? UINavigationController,
              let page = navigation.topViewController?.viewIfLoaded, let window = page.window,
              window === view.window, metal.superview === page else {
            clearPageMenuNavigation()
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            return
        }
        let edge = traitCollection.verticalBarEdge
        let safe = page.safeAreaLayoutGuide.layoutFrame
        let regions = ActiveReservedViewportRegion.capture(in: page)
        let tap: CGFloat = 48
        let vertical = edge == .leading || edge == .trailing
        if !pageCommands, presentedViewController == nil {
            let rows = readPageMenuRows()
            if rows.map({ $0.action.kind }) == ["network_scene_cancel", "network_scene_save"] {
                setCompanion(nil, identifier: Self.pageMenuIdentifier)
                placedNetworkCard = placePairedPageActions(rows, navigation: navigation, page: page,
                    window: window, regions: regions, networkCard: true)
                return
            }
            if vertical, regions.contains(where: { $0.kind == .division }),
               let close = rows.first, close.action.kind == "pending_close" {
                setCompanion(nil, identifier: Self.pageMenuIdentifier)
                placePendingClose(close, navigation: navigation, page: page, window: window, regions: regions)
                return
            }
        }
        guard pageCommands else {
            clearPageMenuNavigation()
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            return
        }
        let add = route == 2 && !metal.compactDock ?
            readPageMenuRows().first(where: { $0.action.kind == "add_routing" }) : nil
        let title = add?.title ?? pageMenuTitle(for: route)
        let symbol = add?.action.symbol ?? (isHome ? "arrow.triangle.branch" : "ellipsis")
        let wide = window.bounds.width > window.bounds.height && safe.width >= 600 && safe.height >= tap
        if vertical || wide || appSettings {
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            if route == 3 || route == 5 {
                let steps = readPageMenuRows().filter { $0.action.kind == "page" }
                if steps.count == 2 {
                    _ = placePairedPageActions(steps, navigation: navigation, page: page, window: window, regions: regions)
                    return
                }
            }
            if pageMenuNavigation !== navigation || pageMenuItem == nil || pendingCloseAction != nil {
                clearPageMenuNavigation()
                let item = UIBarButtonItem(title: title, image: UIImage(systemName: symbol),
                    primaryAction: UIAction { [weak self] _ in self?.showPageMenu() })
                item.axisBehavior = .verticalPreferred
                item.isEnabled = false
                navigation.topViewController?.navigationItem.setRightBarButton(item, animated: false)
                navigation.setNavigationBarHidden(false, animated: false)
                pageMenuNavigation = navigation
                pageMenuItem = item
                navigation.view.layoutIfNeeded()
            }
            if pageMenuItem?.title != title {
                pageMenuItem?.title = title
                pageMenuItem?.image = UIImage(systemName: symbol)
            }
            pageMenuItem?.accessibilityLabel = title
            var frame = pageMenuItem?.frame(in: page) ?? .zero
            // UIKit can temporarily hide the bar item while dismissing its menu.
            if isHome, frame.isEmpty, homePopover != nil, let previous = homeAnchor, previous.bounds == view.bounds {
                frame = page.convert(previous.frame, from: view)
            }
            let visible = navigation.navigationBar.window === window && !frame.isEmpty &&
                !frame.isInfinite && window.bounds.contains(window.convert(frame, from: page)) &&
                !regions.contains(where: { $0.frame.intersects(frame) })
            homeAnchor = isHome && visible ? (view.bounds, view.convert(frame, from: page)) : nil
            let enabled = visible && (appSettings || menuReady) && (add?.enabled ?? true)
            if pageMenuItem?.isEnabled != enabled { pageMenuItem?.isEnabled = enabled }
            visibleLauncher = visible
            return
        }

        clearPageMenuNavigation()
        let bottomBand = CGRect(x: safe.minX, y: safe.maxY - tap, width: safe.width, height: tap)
        let divisions = regions.filter { $0.kind == .division }.map(\.frame)
        let flat = divisions.isEmpty && traitCollection.verticalSizeClass == .regular
        let hinge = DuoSheetPlacement.horizontalFold(in: divisions[...])
        let tabletop = divisions.count == 1 && hinge.map {
            $0.minX <= safe.minX && $0.maxX >= safe.maxX &&
            $0.minY > safe.minY && safe.maxY - $0.maxY >= 3 * tap + 8
        } == true
        guard traitCollection.userInterfaceIdiom == .phone, window.bounds.width <= window.bounds.height,
              safe.width >= 600, safe.height >= tap, flat || tabletop,
              !regions.contains(where: { $0.frame.intersects(bottomBand) }) else {
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            return
        }
        let companion = tab(forIdentifier: Self.pageMenuIdentifier) ?? UITab(
            title: title, image: UIImage(systemName: symbol), identifier: Self.pageMenuIdentifier
        ) { _ in UIViewController() }
        if companion.title != title {
            companion.title = title
            companion.image = UIImage(systemName: symbol)
        }
        if companion.isEnabled != (add?.enabled ?? true) { companion.isEnabled = add?.enabled ?? true }
        setCompanion(companion, identifier: Self.pageMenuIdentifier)
        visibleLauncher = companion.hasVisiblePlacement
    }

    @available(iOS 27.1, *)
    private func placePendingClose(_ row: PageCommand, navigation: UINavigationController,
                                   page: UIView, window: UIWindow, regions: [ActiveReservedViewportRegion]) {
        guard let ticket = row.action.id else { return }
        if pageMenuNavigation !== navigation || pendingCloseAction != row.action {
            clearPageMenuNavigation()
            let item = UIBarButtonItem(title: row.title, image: UIImage(systemName: "xmark"),
                                       primaryAction: UIAction { [weak self] _ in _ = self?.performPendingClose(row.action) })
            item.axisBehavior = .verticalPreferred
            item.visibilityPriority = .high
            item.isEnabled = false
            item.isAccessibilityElement = false
            navigation.topViewController?.navigationItem.setRightBarButton(item, animated: false)
            navigation.setNavigationBarHidden(false, animated: false)
            pageMenuNavigation = navigation
            pageMenuItem = item
            pendingCloseAction = row.action
        }
        guard let item = pageMenuItem else { return }
        let frame = item.frame(in: page) ?? .zero
        let keyboard = page.convert(window.keyboardLayoutGuide.layoutFrame, from: window)
        // The close control must be in real UIKit chrome, outside the Slint body.
        let placed = row.enabled && navigation.navigationBar.window === window &&
            !frame.isEmpty && !frame.isInfinite && window.bounds.contains(window.convert(frame, from: page)) &&
            !frame.intersects(metal.frame) && !frame.intersects(keyboard) &&
            !regions.contains(where: { $0.frame.intersects(frame) })
        let admitted: Bool
        if placed {
            admitted = ticket.withCString { polaris_ios_surface_set_pending_close(id, $0) }
        } else {
            _ = polaris_ios_surface_set_pending_close(id, nil)
            admitted = false
        }
        if item.title != row.title { item.title = row.title }
        if item.accessibilityLabel != row.title { item.accessibilityLabel = row.title }
        if item.isEnabled != admitted { item.isEnabled = admitted }
        if item.isAccessibilityElement != admitted { item.isAccessibilityElement = admitted }
    }

    private func performPendingClose(_ action: PageCommand.Action) -> Bool {
        guard canInteractWithApp, presentedViewController == nil, pendingCloseAction == action else { return false }
        updatePageMenu()
        guard pendingCloseAction == action, pageMenuItem?.isEnabled == true,
              submitPageMenuAction(action) else { return false }
        updatePageCommands()
        return true
    }

    @available(iOS 27.1, *)
    private func placePairedPageActions(_ rows: [PageCommand], navigation: UINavigationController,
                                       page: UIView, window: UIWindow, regions: [ActiveReservedViewportRegion],
                                       networkCard: Bool = false) -> Bool {
        if pageMenuNavigation !== navigation || pairedPageRows.map({ $0.action.kind }) != rows.map({ $0.action.kind }) {
            clearPageMenuNavigation()
            pairedPageItems = rows.enumerated().map { index, row in
                let item = UIBarButtonItem(title: row.title, image: row.action.symbol.flatMap { UIImage(systemName: $0) },
                                           primaryAction: UIAction { [weak self] _ in self?.performPairedPageAction(index) })
                item.axisBehavior = .verticalPreferred
                item.visibilityPriority = .high
                item.isEnabled = false
                if row.action.kind == "network_scene_save" { item.style = .prominent }
                return item
            }
            navigation.topViewController?.navigationItem.setRightBarButtonItems(Array(pairedPageItems.reversed()), animated: false)
            navigation.setNavigationBarHidden(false, animated: false)
            pageMenuNavigation = navigation
        }
        pairedPageRows = rows
        let frames = pairedPageItems.compactMap { $0.frame(in: page) }
        let keyboard = page.convert(window.keyboardLayoutGuide.layoutFrame, from: window)
        let visible = navigation.navigationBar.window === window && frames.count == 2 &&
            !frames[0].intersects(frames[1]) && frames.allSatisfy { frame in
                !frame.isEmpty && !frame.isInfinite && window.bounds.contains(window.convert(frame, from: page)) &&
                    !regions.contains(where: { $0.frame.intersects(frame) }) &&
                    (!networkCard || (!frame.intersects(metal.frame) && !frame.intersects(keyboard)))
            }
        let admitted: Bool
        if networkCard {
            admitted = polaris_ios_surface_set_network_card_actions(id, visible)
        } else {
            polaris_ios_surface_set_activity_paging(id, visible)
            admitted = visible
        }
        for (item, row) in zip(pairedPageItems, rows) {
            if item.title != row.title { item.title = row.title }
            if item.accessibilityLabel != row.title { item.accessibilityLabel = row.title }
            if item.accessibilityValue != row.detail { item.accessibilityValue = row.detail }
            let enabled = admitted && row.enabled
            if item.isEnabled != enabled { item.isEnabled = enabled }
            if networkCard { item.isAccessibilityElement = enabled }
        }
        return admitted
    }

    private func performPairedPageAction(_ index: Int) {
        guard canInteractWithApp, presentedViewController == nil,
              pairedPageRows.indices.contains(index) else { return }
        let action = pairedPageRows[index].action
        updatePageMenu()
        guard pairedPageItems.indices.contains(index), pairedPageRows.indices.contains(index),
              pairedPageItems[index].isEnabled, pairedPageRows[index].action == action else { return }
        if action.kind == "network_scene_cancel" || action.kind == "network_scene_save" {
            metal.finishComposition()
            if submitPageMenuAction(action) { updatePageCommands() }
        } else {
            _ = submitPageMenuAction(action)
        }
    }

    private func clearPageMenuNavigation() {
        homePopover?.dismiss(animated: false)
        if nativeBack == nil || pageMenuNavigation !== settingsNavigation {
            pageMenuNavigation?.setNavigationBarHidden(true, animated: false)
        }
        pageMenuNavigation?.topViewController?.navigationItem.setRightBarButtonItems(nil, animated: false)
        pageMenuNavigation = nil
        pageMenuItem = nil
        homeAnchor = nil
        if pendingCloseAction != nil { _ = polaris_ios_surface_set_pending_close(id, nil) }
        pendingCloseAction = nil
        pairedPageItems.removeAll()
        pairedPageRows.removeAll()
        polaris_ios_surface_set_activity_paging(id, false)
    }

    private var canOpenAppSettings: Bool {
        if #available(iOS 27.1, *) {
            return canInteractWithApp && selectedTab?.identifier == Self.destinationKeys.last
                && !polaris_ios_surface_has_settings_back(id)
        }
        return false
    }

    private func readPageMenuRows() -> [PageCommand] {
        let reply = Reply()
        polaris_ios_page_menu_read(id, UInt(bitPattern: Unmanaged.passUnretained(reply).toOpaque()), Reply.textResult)
        guard let data = reply.text?.data(using: .utf8) else { return [] }
        return (try? JSONDecoder().decode([PageCommand].self, from: data)) ?? []
    }

    // UIKit keeps a dismissed form sheet registered briefly after the
    // presentation container is hidden. Only the remounted page can take input.
    private var returningToPage: Bool {
        guard let sheet = nodeSheet, !sheet.interrupted, sheet.phase == .dismissing,
              sheet.pageIndex == 0, metal.superview !== sheet.card.slot else { return false }
        return presentedViewController == nil || (presentedViewController === sheet.navigation &&
            sheet.navigation.presentationController?.containerView?.isHidden == true)
    }

    private var pageAcceptsInput: Bool {
        guard pendingNodeSheet == nil,
              nodeSheet == nil ? presentedViewController == nil : returningToPage
        else { return false }
        // On Duo, Slint can request a new sheet one frame before UIKit
        // presents it. A negative height means layout is still pending.
        return !hasDuoHinge || polaris_ios_surface_node_sheet_height(id) == 0
    }

    private var nodeSheetAcceptsInput: Bool {
        guard let sheet = nodeSheet, sheet.phase == .presented, !sheet.interrupted else { return false }
        return canInteractWithApp && readyFrame && metal.superview === sheet.card.slot
            && presentedViewController === sheet.navigation && sheet.navigation.presentedViewController == nil
    }

    private var canShowNodeSheet: Bool {
        canInteractWithApp || (restoreNodeSheet && contentIsUnlocked && !metal.needsRecovery)
    }

    private func prepareNodeSheetFrame() -> Bool {
        guard #available(iOS 27.1, *), hasDuoHinge || nodeSheet != nil || pendingNodeSheet != nil || restoreNodeSheet else {
            return true
        }
        // Keep the new press until UIKit can use it to choose the correct pane.
        let press = nodeSheet?.phase == .dismissing ? nil : metal.takePressOrigin()
        if let style = nodePagePictureStyle, style != view.traitCollection.userInterfaceStyle {
            nodePagePicture?.subviews.first?.removeFromSuperview()
            nodePagePictureStyle = nil
        }
        if let sheet = nodeSheet {
            guard !sheet.interrupted else { return false }
            guard canShowNodeSheet else {
                interruptNodeSheet()
                return false
            }
            if sheet.phase == .dismissing {
                // A second tap can request a new sheet while UIKit finishes
                // dismissing the first. Do not paint it inline on the page.
                return returningToPage && polaris_ios_surface_node_sheet_height(id) == 0
            }
            let height = hasDuoHinge ? CGFloat(polaris_ios_surface_node_sheet_height(id)) : 0
            guard height == -1 || (height.isFinite && height > 0) else {
                restoreNodeSheet = false
                dismissNodeSheet(sheet)
                // The remounted page can use this display-link tick.
                return returningToPage
            }
            if sheet.phase == .presented, let page = pages[sheet.pageIndex].viewIfLoaded, metal.superview === page {
                // A resize invalidates a pending pass. Only use a submitted page frame.
                guard readyFrame && !metal.needsNodeBackdrop else {
                    metal.needsNodeBackdrop = true
                    return true
                }
                clearNodePagePicture()
                captureNodePage(in: page, pageIndex: sheet.pageIndex, refreshed: true)
                mountNodeSheet(sheet)
                return false
            }
            // A full-height hosted editor (e.g. categories) may keep returning -1.
            // Its placement is already known, but the page behind it still rotates.
            if height > 0 {
                updateNodeSheetHeader(sheet)
                if sheet.height != height { placeNodeSheet(sheet, height: height) }
            }
            guard metal.superview === sheet.card.slot else { return false }
            if sheet.needsPageRefresh, sheet.phase == .presented, readyFrame,
               sheet.transitionCover.superview == nil {
                refreshNodePage(behind: sheet)
            }
            return true
        }
        guard canShowNodeSheet, view.window?.isKeyWindow == true, presentedViewController == nil else {
            discardPendingNodeSheet()
            return true
        }
        let pageIndex = Int(polaris_ios_surface_selected_page(id))
        guard hasDuoHinge, (0...2).contains(pageIndex), pages.indices.contains(pageIndex),
              let page = pages[pageIndex].viewIfLoaded, metal.superview === page else {
            discardPendingNodeSheet()
            finishNodeSheetRestore()
            return true
        }
        let height = CGFloat(polaris_ios_surface_node_sheet_height(id))
        guard height == -1 || (height.isFinite && height > 0) else {
            discardPendingNodeSheet()
            finishNodeSheetRestore()
            return true
        }
        if pendingNodeSheet == nil {
            let source = press.map { (bounds: view.bounds, x: view.convert($0, from: view.window).x) }
                ?? pageMenuItem?.frame(in: view).map { (bounds: view.bounds, x: $0.midX) }
            pendingNodeSheet = NodeSheet(pageIndex: pageIndex, source: source)
            // Render the current layout without the menu before UIKit moves our one Metal view.
            metal.needsNodeBackdrop = pageIndex != 0 && !restoreNodeSheet
        } else if !readyFrame && pageIndex != 0 && !restoreNodeSheet {
            // Metal reset the frame for a new layout. Keep the request, not the old picture.
            clearNodePagePicture()
            metal.needsNodeBackdrop = true
        }
        guard readyFrame && !metal.needsNodeBackdrop else { return true }
        if nodePagePicture == nil { captureNodePage(in: page, pageIndex: pageIndex) }
        guard height > 0, let sheet = pendingNodeSheet else { return true }
        pendingNodeSheet = nil
        showNodeSheet(sheet, height: height)
        return false
    }

    // Keep the form and focus alive while the same surface draws a page-sized
    // frame behind the card, with the new rail, safe area and hinge.
    private func refreshNodePage(behind sheet: NodeSheet) {
        sheet.needsPageRefresh = false
        let cover = sheet.transitionCover
        cover.frame = sheet.card.slot.bounds
        if let picture = metal.snapshotView(afterScreenUpdates: false) {
            picture.frame = cover.bounds
            picture.autoresizingMask = [.flexibleWidth, .flexibleHeight]
            cover.addSubview(picture)
        }
        sheet.card.slot.addSubview(cover)
        metal.waitForNextFrame()
        metal.needsNodeBackdrop = true
        moveContent(to: pages[sheet.pageIndex])
        if let background = nodePagePicture { background.superview?.bringSubviewToFront(background) }
        updatePageMenu()
        view.layoutIfNeeded()
        metal.layoutIfNeeded()
    }

    private func captureNodePage(in page: UIView, pageIndex: Int, refreshed: Bool = false) {
        let picture = UIView(frame: metal.frame)
        picture.backgroundColor = Self.pageFill
        picture.clipsToBounds = true
        picture.isUserInteractionEnabled = false
        picture.accessibilityElementsHidden = true
        if !restoreNodeSheet, let snapshot = metal.snapshotView(afterScreenUpdates: refreshed || pageIndex != 0) {
            snapshot.frame = picture.bounds
            picture.addSubview(snapshot)
            nodePagePictureStyle = view.traitCollection.userInterfaceStyle
            let veil = UIVisualEffectView(effect: nil)
            veil.frame = picture.bounds
            snapshot.addSubview(veil)
            nodePageVeil = veil
            refreshNodePageBlur()
        }
        page.insertSubview(picture, aboveSubview: metal)
        nodePagePicture = picture
    }

    @available(iOS 27.1, *)
    private func showNodeSheet(_ sheet: NodeSheet, height: CGFloat) {
        clearNodeSheetExitPicture()
        let card = sheet.card
        let navigation = sheet.navigation
        navigation.modalPresentationStyle = .formSheet
        navigation.isModalInPresentation = true
        navigation.presentationController?.delegate = self
        let picker = sheet.pageIndex == 0
        let close = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self, weak sheet] _ in
            guard let self, let sheet else { return }
            if picker {
                sheet.card.close?()
            } else {
                closeNativeNodeHeader(sheet, form: false)
            }
        })
        close.accessibilityLabel = localized("navClose")
        if picker {
            card.navigationItem.leftBarButtonItem = close
            navigation.setNavigationBarHidden(false, animated: false)
            let reply = Reply()
            polaris_ios_home_picker_title(id, UInt(bitPattern: Unmanaged.passUnretained(reply).toOpaque()), Reply.textResult)
            card.navigationItem.title = reply.text
        } else if sheet.pageIndex == 2 {
            // The live routing editor owns its toolbar, nested picker and draft confirmation.
            navigation.setNavigationBarHidden(true, animated: false)
        } else {
            sheet.closeButton = close
            sheet.cancelButton = UIBarButtonItem(image: UIImage(systemName: "xmark"),
                primaryAction: UIAction { [weak self, weak sheet] _ in
                    guard let self, let sheet else { return }
                    closeNativeNodeHeader(sheet, form: true)
                })
            let save = UIBarButtonItem(image: UIImage(systemName: "checkmark"),
                primaryAction: UIAction { [weak self, weak sheet] _ in
                    guard let self, let sheet, nodeSheet === sheet, nodeSheetAcceptsInput,
                          sheet.header?.isForm == true, readNodeSheetHeader()?.canSave == true else { return }
                    metal.finishComposition()
                    _ = polaris_ios_surface_save_node_sheet(id)
                })
            save.style = .prominent
            sheet.saveButton = save
            updateNodeSheetHeader(sheet)
        }
        navigation.view.backgroundColor = Self.nodeSheetFill
        navigation.view.accessibilityViewIsModal = true
        navigation.view.semanticContentAttribute = view.semanticContentAttribute
        card.view.backgroundColor = Self.nodeSheetFill
        card.pageWidth.constant = 560
        card.readingPane = { [weak metal] in metal?.readingPane }
        card.close = { [weak self, weak sheet] in
            guard let self, let sheet, nodeSheet === sheet, nodeSheetAcceptsInput else { return }
            metal.finishComposition()
            if polaris_ios_surface_cancel_node_sheet(id), picker,
               polaris_ios_surface_node_sheet_height(id) == 0 {
                dismissNodeSheet(sheet)
            }
        }
        card.appearing = { [weak self, weak sheet] in
            guard let self, let sheet, nodeSheet === sheet, !sheet.interrupted else { return }
            mountNodeSheet(sheet)
        }

        metal.finishComposition()
        metal.canReceiveInput = false
        detailBack = nil
        nodeSheet = sheet
        placeNodeSheet(sheet, height: height)
        present(navigation, animated: !restoreNodeSheet) { [weak self, weak sheet] in
            // UIKit can ignore a dismissal while the sheet is still arriving.
            DispatchQueue.main.async { [weak self, weak sheet] in
                guard let self, let sheet, nodeSheet === sheet else { return }
                sheet.phase = .presented
                if sheet.interrupted {
                    interruptNodeSheet()
                } else {
                    metal.canReceiveInput = nodeSheetAcceptsInput
                }
            }
        }
    }

    private func readNodeSheetHeader() -> NodeSheetHeader? {
        let reply = Reply()
        polaris_ios_surface_node_sheet_header(
            id, UInt(bitPattern: Unmanaged.passUnretained(reply).toOpaque()), Reply.nodeSheetHeaderResult)
        return reply.nodeSheetHeader
    }

    @available(iOS 27.1, *)
    private func updateNodeSheetHeader(_ sheet: NodeSheet) {
        guard sheet.pageIndex == 1 else { return }
        let header = readNodeSheetHeader()
        let headerChanged = sheet.header?.isForm != header?.isForm
        let form = header?.isForm == true
        let item = sheet.card.navigationItem
        if item.title != header?.title { item.title = header?.title }
        let close = form ? sheet.cancelButton : sheet.closeButton
        let save = form ? sheet.saveButton : nil
        if let close, close.isEnabled != (header?.canClose == true) {
            close.isEnabled = header?.canClose == true
        }
        if form, let close, close.accessibilityLabel != header?.cancel {
            close.title = header?.cancel
            close.accessibilityLabel = header?.cancel
        }
        if let save {
            if save.accessibilityLabel != header?.save {
                save.title = header?.save
                save.accessibilityLabel = header?.save
            }
            if save.isEnabled != (header?.canSave == true) { save.isEnabled = header?.canSave == true }
        }
        // In the vertical navigation bar, UIKit lays out the primary action first.
        let submitFirst = form && sheet.card.traitCollection.verticalBarEdge != .unspecified
        let left = submitFirst ? save : close
        let right = submitFirst ? close : save
        if item.leftBarButtonItem !== left { item.leftBarButtonItem = left }
        if item.rightBarButtonItem !== right { item.rightBarButtonItem = right }
        let hideBar = header == nil
        if sheet.navigation.isNavigationBarHidden != hideBar {
            sheet.navigation.setNavigationBarHidden(hideBar, animated: false)
        }
        sheet.header = header
        if headerChanged, metal.superview === sheet.card.slot {
            polaris_ios_surface_set_node_sheet(id, true, header?.isForm == false, form)
        }
    }

    private func closeNativeNodeHeader(_ sheet: NodeSheet, form: Bool) {
        // The live editor may have changed before UIKit updates its bar items.
        guard nodeSheet === sheet, nodeSheetAcceptsInput, sheet.header?.isForm == form,
              let header = readNodeSheetHeader(), header.isForm == form, header.canClose else { return }
        sheet.card.close?()
    }

    func presentationControllerDidAttemptToDismiss(_ presentationController: UIPresentationController) {
        guard let sheet = nodeSheet, presentationController.presentedViewController === sheet.navigation else { return }
        // Let the current picker or editor handle a downward swipe, including unsaved edits.
        sheet.card.close?()
    }

    @available(iOS 27.1, *)
    private func placeNodeSheet(_ state: NodeSheet, height: CGFloat) {
        guard let sheet = state.navigation.sheetPresentationController, view.window != nil else { return }
        let safe = view.safeAreaLayoutGuide.layoutFrame
        guard !safe.isEmpty, !safe.isInfinite, view.bounds.contains(safe) else { return }
        let divisions = ActiveReservedViewportRegion.capture(in: view).filter { $0.kind == .division }.map(\.frame)
        let posture = [view.bounds, safe] + divisions
        let placement = DuoSheetPlacement.resolve(divisions: divisions[...]) {
            if let source = state.source, source.bounds == view.bounds {
                return .pressed(x: source.x, leftToRight: view.effectiveUserInterfaceLayoutDirection != .rightToLeft)
            }
            let edge = traitCollection.verticalBarEdge
            if edge == .leading { return .besideBar(leading: true) }
            if edge == .trailing { return .besideBar(leading: false) }
            return nil
        }
        let preferred: UISheetPresentationController.Placement = switch placement {
        case .automatic: .automatic
        case .center: .center
        case .leading: .leading
        case .trailing: .trailing
        }
        guard height != state.height || posture != state.posture || sheet.preferredPlacement != preferred else { return }
        let fold = DuoSheetPlacement.horizontalFold(in: divisions[...])
        let available = fold.map { safe.maxY - $0.maxY }
        if let available, available <= 0 { return }
        if !state.posture.isEmpty, state.posture != posture { state.needsPageRefresh = true }
        state.height = height
        state.posture = posture
        let limit = min(height, available ?? height)
        let place = {
            sheet.preferredPlacement = preferred
            sheet.preferredCornerRadius = 40
            state.navigation.preferredContentSize = CGSize(width: 560,
                height: fold == nil ? height : UIView.layoutFittingExpandedSize.height)
            sheet.detents = [.custom { context in min(limit, context.maximumDetentValue) }]
        }
        if state.phase == .presented { sheet.animateChanges(place) } else { place() }
    }

    private func mountNodeSheet(_ sheet: NodeSheet) {
        let slot = sheet.card.slot
        guard metal.superview !== slot else { return }
        metal.pageContent = nil
        dockedKeyboardBottom.isActive = false
        NSLayoutConstraint.deactivate(contentConstraints)
        metal.waitForNextFrame()
        if sheet.phase != .presented {
            metal.removeFromSuperview()
            metal.frame = .zero
        }
        polaris_ios_surface_set_node_sheet(id, true, sheet.header?.isForm == false, sheet.header?.isForm == true)
        slot.addSubview(metal)
        NSLayoutConstraint.activate([
            metal.topAnchor.constraint(equalTo: slot.topAnchor), metal.bottomAnchor.constraint(equalTo: slot.bottomAnchor),
            metal.leadingAnchor.constraint(equalTo: slot.leadingAnchor), metal.trailingAnchor.constraint(equalTo: slot.trailingAnchor),
        ])
        // The previous page drawable can still be attached to this layer.
        let transition = sheet.transitionCover
        transition.backgroundColor = Self.nodeSheetFill
        transition.isUserInteractionEnabled = false
        transition.accessibilityElementsHidden = true
        transition.frame = slot.bounds
        transition.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        slot.addSubview(transition)
    }

    private func interruptNodeSheet() {
        clearNodeSheetExitPicture()
        metal.needsNodeBackdrop = false
        if pendingNodeSheet != nil || nodeSheet.map({ $0.phase != .dismissing }) == true {
            restoreNodeSheet = true
        }
        pendingNodeSheet = nil
        clearNodePagePicture()
        guard let sheet = nodeSheet else { return }
        if canInteractWithApp { metal.finishComposition() }
        metal.canReceiveInput = false
        sheet.interrupted = true
        sheet.navigation.viewIfLoaded?.isHidden = true
        sheet.navigation.viewIfLoaded?.accessibilityElementsHidden = true
        sheet.navigation.presentationController?.containerView?.isHidden = true
        documentTransfer?.interrupt()
        dismissNodeSheet(sheet)
    }

    private func dismissNodeSheet(_ sheet: NodeSheet) {
        guard sheet.phase == .presented else { return }
        let returnsHome = sheet.pageIndex == 0 && hasDuoHinge && nodeSheetAcceptsInput
            && polaris_ios_surface_node_sheet_height(id) == 0
        let motionReduced = UIAccessibility.isReduceMotionEnabled
        // UIKit owns a drag that's still in progress. Once it hands dismissal
        // back to us, a missing picture must not prolong the modal input barrier.
        let dismissImmediately = returnsHome && (motionReduced || sheet.navigation.transitionCoordinator == nil)
        let exitPicture = dismissImmediately && !motionReduced ? captureNodeSheetExit(sheet) : nil

        sheet.phase = .dismissing
        // The keyboard guide can collapse the editor slot during dismissal.
        // Keep its last frame on the moving card, outside the clipped slot.
        if !dismissImmediately, !sheet.interrupted, metal.superview === sheet.card.slot,
           let picture = metal.snapshotView(afterScreenUpdates: false) {
            picture.frame = metal.convert(metal.bounds, to: sheet.card.view)
            picture.isUserInteractionEnabled = false
            picture.accessibilityElementsHidden = true
            sheet.card.view.addSubview(picture)
            sheet.dismissalPicture = picture
        }
        metal.finishComposition()
        metal.canReceiveInput = false
        if dismissImmediately, !sheet.interrupted, canInteractWithApp,
           let container = sheet.navigation.presentationController?.containerView {
            container.isHidden = true
            returnNodeSheetContent(sheet)
            if let exitPicture, let window = view.window {
                // The system dimmer briefly outlives the sheet. Keep the inert
                // card in the same window above it so it never flashes dark.
                exitPicture.frame = view.convert(exitPicture.frame, to: window)
                window.addSubview(exitPicture)
                nodeSheetExitPicture = exitPicture
            }
            view.layoutIfNeeded()
            metal.layoutIfNeeded()
        }
        let finish: () -> Void = { [weak self, weak sheet] in
            guard let self, let sheet, nodeSheet === sheet else { return }
            nodeSheet = nil
            defer { sheet.afterDismiss?() }
            guard id != 0 else { return }
            if !dismissImmediately || metal.superview === sheet.card.slot {
                returnNodeSheetContent(sheet)
            } else {
                clearNodePagePicture()
                revealIfReady()
            }
            reflectSelectedDestination()
            if #available(iOS 27.1, *), sheet.afterDismiss == nil, !sheet.interrupted,
               sheet.homeMenuRequest == generation, polaris_ios_surface_selected_page(id) == 0 {
                showPageMenu()
            }
        }
        if dismissImmediately {
            UIView.performWithoutAnimation { dismiss(animated: false, completion: finish) }
        } else {
            dismiss(animated: !sheet.interrupted, completion: finish)
        }
        if let exitPicture, nodeSheetExitPicture === exitPicture {
            UIView.animate(withDuration: 0.24, delay: 0, options: [.curveLinear, .allowUserInteraction]) {
                exitPicture.transform = CGAffineTransform(translationX: 0, y: 24)
                exitPicture.alpha = 0
            } completion: { _ in
                exitPicture.removeFromSuperview()
            }
        }
    }

    private func returnNodeSheetContent(_ sheet: NodeSheet) {
        metal.needsNodeBackdrop = false
        polaris_ios_surface_set_node_sheet(id, false, false, false)
        metal.waitForNextFrame()
        // Reparent directly within the same window so the existing Metal
        // surface only needs its geometry and hit map refreshed.
        moveContent(to: pages[sheet.pageIndex])
        if let picture = nodePagePicture { picture.superview?.bringSubviewToFront(picture) }
    }

    private func captureNodeSheetExit(_ sheet: NodeSheet) -> UIView? {
        guard let card = sheet.navigation.viewIfLoaded, let window = view.window,
              card.window === window else { return nil }
        let frame = card.convert(card.bounds, to: view)
        guard !frame.isEmpty, !frame.isInfinite, view.bounds.contains(frame),
              frame.width < view.bounds.width || frame.height < view.bounds.height,
              let picture = card.snapshotView(afterScreenUpdates: false) else { return nil }
        picture.frame = frame
        picture.layer.cornerRadius = sheet.navigation.sheetPresentationController?.preferredCornerRadius ?? 0
        picture.layer.cornerCurve = .continuous
        picture.clipsToBounds = true
        picture.isUserInteractionEnabled = false
        picture.accessibilityElementsHidden = true
        return picture
    }

    private func clearNodeSheetExitPicture() {
        nodeSheetExitPicture?.removeFromSuperview()
        nodeSheetExitPicture = nil
    }

    private func refreshNodePageBlur() {
        guard let veil = nodePageVeil else { return }
        // UIKit finishes the paused effect on backgrounding. Restore the same
        // fraction on the existing snapshot before the scene becomes visible.
        nodePageBlur?.stopAnimation(true)
        nodePageBlur = nil
        veil.effect = nil
        guard !UIAccessibility.isReduceTransparencyEnabled else { return }
        let animator = UIViewPropertyAnimator(duration: 1, curve: .linear) {
            veil.effect = UIBlurEffect(style: .systemUltraThinMaterial)
        }
        animator.fractionComplete = 0.10
        nodePageBlur = animator
    }

    private func clearNodePagePicture() {
        nodePageBlur?.stopAnimation(true)
        nodePageBlur = nil
        nodePageVeil = nil
        nodePagePicture?.removeFromSuperview()
        nodePagePicture = nil
        nodePagePictureStyle = nil
    }

    private func discardPendingNodeSheet() {
        guard pendingNodeSheet != nil else { return }
        metal.needsNodeBackdrop = false
        pendingNodeSheet = nil
        clearNodePagePicture()
    }

    private func firstContentFrame() {
        if let sheet = nodeSheet, !returningToPage {
            guard sheet.phase != .dismissing, metal.superview === sheet.card.slot else { return }
            if !sheet.interrupted {
                sheet.transitionCover.removeFromSuperview()
                sheet.transitionCover.subviews.forEach { $0.removeFromSuperview() }
                restoreNodeSheet = false
            }
        } else if pendingNodeSheet == nil {
            clearNodePagePicture()
            if !cover.isHidden && contentIsUnlocked { updatePageMenu() }
        }
        revealIfReady()
    }

    private func finishNodeSheetRestore() {
        guard restoreNodeSheet else { return }
        restoreNodeSheet = false
        revealIfReady()
    }

    // A bar item's standard UIMenu can put its first command directly over the
    // launcher. Keep this compact selector on the inside edge, even on a phone.
    private final class ModePopover: UIViewController, UIPopoverPresentationControllerDelegate {
        func adaptivePresentationStyle(for controller: UIPresentationController,
                                       traitCollection: UITraitCollection) -> UIModalPresentationStyle { .none }
        func adaptivePresentationStyle(for controller: UIPresentationController) -> UIModalPresentationStyle { .none }
    }

    private func showModePopover(at anchor: CGRect) {
        let menu = ModePopover()
        menu.modalPresentationStyle = .popover
        guard let popover = menu.popoverPresentationController else { return }
        popover.delegate = menu
        popover.sourceView = view
        popover.sourceRect = anchor
        popover.permittedArrowDirections = anchor.midX < view.bounds.midX ? .left : .right
        popover.passthroughViews = []
        let divisions = ActiveReservedViewportRegion.capture(in: view).filter { $0.kind == .division }
        if !divisions.isEmpty, let pane = ViewportGeometry.contentPanes(in: view.bounds, avoiding: divisions,
            leftToRight: true).panes.first(where: { $0.contains(anchor) }) {
            popover.popoverLayoutMargins = UIEdgeInsets(top: pane.minY, left: pane.minX,
                bottom: view.bounds.maxY - pane.maxY, right: view.bounds.maxX - pane.maxX)
        }
        guard populateModes(menu) else { return }
        homePopover = menu
        present(menu, animated: true)
    }

    private func populateModes(_ menu: ModePopover) -> Bool {
        let rows = readPageMenuRows().filter { $0.action.kind == "set_traffic_mode" }
        guard !rows.isEmpty else { return false }
        let stack = menu.viewIfLoaded as? UIStackView ?? UIStackView()
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        stack.axis = .vertical
        for row in rows {
            var style = UIButton.Configuration.plain()
            style.title = row.title
            style.image = UIImage(systemName: row.selected ? "checkmark.circle.fill" : "circle")
            style.imagePadding = 10
            let button = UIButton(configuration: style, primaryAction: UIAction { [weak self, weak menu] _ in
                guard let self, let menu, homePopover === menu, canInteractWithApp else { return }
                // A configuration refresh invalidates the old action. Require a
                // fresh tap on the new choices instead of replaying it.
                if submitPageMenuAction(row.action) || !populateModes(menu) {
                    menu.dismiss(animated: true)
                }
            })
            button.contentHorizontalAlignment = .leading
            button.accessibilityLabel = row.title
            if row.selected { button.accessibilityTraits.insert(.selected) }
            button.isEnabled = row.enabled
            button.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
            stack.addArrangedSubview(button)
        }
        if menu.viewIfLoaded !== stack { menu.view = stack }
        let size = stack.systemLayoutSizeFitting(UIView.layoutFittingCompressedSize)
        menu.preferredContentSize = CGSize(width: max(156, size.width), height: size.height)
        return true
    }

    @available(iOS 27.1, *)
    private func showPageMenu() {
        if let homePopover { homePopover.dismiss(animated: true); return }
        // Home accepts taps before UIKit releases the outgoing picker.
        // Present the requested menu as soon as its presenter is free.
        if let sheet = nodeSheet, returningToPage, presentedViewController != nil, canInteractWithApp,
           polaris_ios_surface_selected_page(id) == 0 {
            sheet.homeMenuRequest = generation
            return
        }
        guard canPresentPolarisDocument, polaris_ios_surface_destination_allowed(id) else { return }
        if polaris_ios_surface_selected_page(id) == 0, let homeAnchor, homeAnchor.bounds == view.bounds {
            showModePopover(at: homeAnchor.frame)
            return
        }
        // The grid stays on the page's existing Metal surface. Only editors need a new host.
        if polaris_ios_surface_toggle_page_tools(id) { return }
        let rows = readPageMenuRows()
        guard rows.count == 1, let row = rows.first, row.enabled,
              row.action.kind == "add_routing" || row.action.kind == "dismiss_details" else { return }
        _ = submitPageMenuAction(row.action)
    }

    func openApplicationSettings(attachment: UInt64, completion: @escaping @Sendable (Bool) -> Void) {
        guard attachment == id, attachment != 0, canInteractWithApp, documentTransfer == nil,
              let url = URL(string: UIApplication.openSettingsURLString) else { completion(false); return }
        UIApplication.shared.open(url, options: [:], completionHandler: completion)
    }

    func openVpnAuthURL(attachment: UInt64, address: String, completion: @escaping @Sendable (Bool) -> Void) {
        guard attachment == id, attachment != 0, canInteractWithApp, documentTransfer == nil,
              let url = URL(string: address), let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http", url.host != nil, url.user == nil,
              url.password == nil else { completion(false); return }
        UIApplication.shared.open(url, options: [:], completionHandler: completion)
    }

    func openUpdateStore(attachment: UInt64, destination: UInt8, appID: UInt64,
                         completion: @escaping @Sendable (Bool) -> Void) {
        guard attachment == id, attachment != 0, canInteractWithApp, documentTransfer == nil else {
            completion(false)
            return
        }
        let address: String
        switch destination {
        case 1 where appID > 0: address = "https://apps.apple.com/app/id\(appID)"
        case 2 where appID == 0: address = "https://apps.apple.com/app/testflight/id899247664"
        default: completion(false); return
        }
        guard let url = URL(string: address) else { completion(false); return }
        UIApplication.shared.open(url, options: [:], completionHandler: completion)
    }

    private func submitPageMenuAction(_ action: PageCommand.Action) -> Bool {
        guard let data = try? JSONEncoder().encode(action),
              let value = String(data: data, encoding: .utf8) else { return false }
        return value.withCString { polaris_ios_page_menu_perform(id, $0) }
    }

    private func refreshAppearance(force: Bool = false, startupWindow: UIWindow? = nil) {
        guard id != 0 else { return }
        let window = startupWindow ?? view.window
        let currentAppearance = startupWindow != nil
            ? PolarisSlintAppearance(theme: polaris_ios_saved_theme(), language: polaris_ios_language())
            : polaris_ios_surface_appearance(id)
        if !force, let appliedAppearance,
           appliedAppearance.theme == currentAppearance.theme,
           appliedAppearance.language == currentAppearance.language { return }
        appliedAppearance = currentAppearance
        let preferred: UIUserInterfaceStyle = switch currentAppearance.theme {
        case 1: .light
        case 2: .dark
        default: .unspecified
        }
        if let window, window.overrideUserInterfaceStyle != preferred {
            window.overrideUserInterfaceStyle = preferred
        }
        let current = preferred == .unspecified ? window?.windowScene?.traitCollection.userInterfaceStyle : preferred
        polaris_ios_surface_set_dark(id, current == .dark)
        if language != currentAppearance.language { detailBack = nil }
        language = currentAppearance.language
        view.semanticContentAttribute = language == 4 ? .forceRightToLeft : .forceLeftToRight
        metal.invalidateGeometry()
        for (page, key) in zip(pages, Self.destinationKeys) {
            let title = localized("nav" + key)
            if #available(iOS 27.0, *) {
                if let tab = tab(forIdentifier: key), tab.title != title { tab.title = title }
            } else {
                page.tabBarItem.title = title
            }
        }
        for navigation in navigations {
            navigation.navigationBar.semanticContentAttribute = view.semanticContentAttribute
        }
    }

    private func localized(_ key: String) -> String {
        Self.localized(key, language: language)
    }

    static func localized(_ key: String, language: UInt8) -> String {
        let languages = ["zh-Hans", "en", "zh-Hant", "ru", "fa"]
        let id = Int(language)
        let language = languages.indices.contains(id) ? languages[id] : "en"
        let path = Bundle.main.path(forResource: language, ofType: "lproj")
        let bundle = path.flatMap { Bundle(path: $0) } ?? .main
        return bundle.localizedString(forKey: key, value: nil, table: "PolarisNative")
    }

    private func showCover(retry: Bool = false) {
        homePopover?.dismiss(animated: false)
        let retry = retry || metal.needsRecovery
        currentMode = .unknown
        metal.waitForNextFrame()
        detailBack = nil
        view.bringSubviewToFront(cover)
        cover.isHidden = false
        interruptNodeSheet()
        updateCoverGuide()
        finishVpnAction(confirmed: false, dismiss: true)
        metal.canReceiveInput = false
        polaris_ios_privacy_present(id, Privacy.unknown.rawValue, 0, 0)
        tabBar.isUserInteractionEnabled = false
        updatePageCommands()
        cover.isAccessibilityElement = !retry
        cover.accessibilityLabel = retry ? nil : localized("loading")
        notice.isHidden = !retry
        notice.text = localized("unavailable")
        action.isHidden = !retry
        action.setTitle(localized("retry"), for: .normal)
    }

    private func protectedDataLost() {
        protectedDataUnavailable = true
        finishVpnAction(confirmed: false, dismiss: true)
        documentTransfer?.interrupt()
        generation &+= 1
        polaris_ios_privacy_invalidate(id)
        authAttempt = nil
        promptedSystem = false
        privacyFeedback = 0
        showCover()
    }

    private func framePresented() {
        refreshAppearance()
        if currentMode == .open && polaris_ios_privacy_locked() {
            showCover()
            readPrivacy()
        }
        reflectSelectedDestination()
        updatePageCommands()
        if quickConnectFrameRetry, canInteractWithApp, readyFrame {
            deliverQuickConnect(allowFrameRetry: false)
        }
    }

    private func revealIfReady() {
        guard active, protectedDataAvailable, readyFrame, currentMode != .unknown,
              currentMode != .open || (!restoreNodeSheet && !polaris_ios_privacy_locked()) else { return }
        cover.isHidden = true
        metal.canReceiveInput = nodeSheet == nil || nodeSheetAcceptsInput || returningToPage
        let open = currentMode == .open
        tabBar.isUserInteractionEnabled = open
        updatePageCommands()
        if open {
            promptedSystem = false
            deliverQuickConnect()
        } else if currentMode == .system, !promptedSystem, authAttempt == nil {
            promptedSystem = true
            authenticate(system: true, input: nil, length: 0)
        }
    }

    private func surfaceFailed() {
        generation &+= 1
        armIdleCheck(deadline: 0)
        showCover(retry: true)
    }

    @objc private func retryCover() {
        if id == 0 {
            retryAttachment?()
            return
        }
        guard active, protectedDataAvailable else { return }
        if metal.needsRecovery {
            metal.retryAfterFailure()
            showCover()
        }
        readPrivacy()
    }

    func privacyPreferenceChanged(attachment: UInt64) {
        guard attachment == id else { return }
        if active {
            readPrivacy()
        } else if polaris_ios_privacy_protected() {
            showCover()
        }
    }

    private func readPrivacy() {
        guard active, protectedDataAvailable, !metal.needsRecovery else { return }
        generation &+= 1
        let receipt = generation
        let reply = Reply()
        reply.privacy = { [weak self] mode, biometry, idleDeadline in
            guard let self, active, protectedDataAvailable,
                  generation == receipt else { return }
            armIdleCheck(deadline: idleDeadline)
            let next = Privacy(rawValue: mode) ?? .unknown
            if next == .unknown {
                showCover(retry: true)
                return
            }
            let sameVisibleMode = currentMode == next && cover.isHidden
            if !sameVisibleMode { showCover() }
            currentMode = next
            if next == .open { privacyFeedback = 0 }
            polaris_ios_privacy_present(id, next.rawValue, biometry, privacyFeedback)
            if next == .open && !cover.isHidden { updatePageMenu() }
            if sameVisibleMode { revealIfReady() }
        }
        polaris_ios_privacy_read(id, reply.transferred, Reply.privacyResult)
    }

    private nonisolated static let curtainSubmitted: @convention(c) (UInt, Bool, UnsafePointer<UInt8>?, Int) -> Void = {
        context, system, input, length in
        MainActor.assumeIsolated {
            let owner = Unmanaged<PolarisSceneContent>.fromOpaque(UnsafeRawPointer(bitPattern: context)!)
                .takeUnretainedValue()
            owner.authenticate(system: system, input: input, length: length)
        }
    }

    private func authenticate(system: Bool, input: UnsafePointer<UInt8>?, length: Int) {
        guard active, protectedDataAvailable, cover.isHidden, authAttempt == nil,
              currentMode == (system ? .system : .password), system || length > 0 else { return }
        lastAuthAttempt &+= 1
        let ticket = lastAuthAttempt
        authAttempt = ticket
        privacyFeedback = 0
        let reply = Reply()
        reply.unlock = { [weak self] result in
            guard let self, authAttempt == ticket else { return }
            authAttempt = nil
            privacyFeedback = result
            // A command completion never removes the shield. It may arrive
            // during LocalAuthentication's temporary scene deactivation.
            if active { readPrivacy() }
        }
        let context = reply.transferred
        if system {
            var reason = localized("authReasonUnlock")
            reason.withUTF8 { buffer in
                polaris_ios_privacy_unlock(id, buffer.baseAddress, buffer.count, true, context, Reply.unlockResult)
            }
        } else {
            polaris_ios_privacy_unlock(id, input, length, false, context, Reply.unlockResult)
        }
    }

    func recordActivity() {
        guard canInteractWithApp else { return }
        // The existing timer can fire early after interaction. The backend
        // checks the new timestamp and returns the remaining deadline.
        polaris_ios_privacy_touch(id)
    }

    private func armIdleCheck(deadline: UInt64) {
        idleTimer?.invalidate()
        idleTimer = nil
        guard deadline != 0 else { return }
        let date = Date(timeIntervalSince1970: TimeInterval(deadline) / 1000)
        let timer = Timer(fire: date, interval: 0, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated { self?.readPrivacy() }
        }
        idleTimer = timer
        RunLoop.main.add(timer, forMode: .common)
    }

    private func deliverQuickConnect(allowFrameRetry: Bool = true) {
        guard canInteractWithApp, readyFrame else { return }
        quickConnectFrameRetry = false
        guard let request = QuickConnectRequest.claim() else { return }
        selectDestination(0)
        let reply = Reply()
        reply.result = { [weak self] handled in
            QuickConnectRequest.complete(handled: handled)
            if handled {
                if let reason = request.refusalReason { NSLog("Polaris QuickControls opened the app: %@", reason) }
            } else if let current = PolarisSceneDelegate.activeContent, current !== self {
                current.deliverQuickConnect()
            } else if allowFrameRetry {
                self?.quickConnectFrameRetry = true
            }
        }
        polaris_ios_quick_connect(id, reply.transferred, Reply.booleanResult)
    }
}
