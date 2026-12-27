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
        guard content.connect() else {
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
        content?.suspend(background: true)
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

@MainActor
private final class Reply {
    var privacy: ((UInt8, UInt8, UInt64) -> Void)?
    var result: ((Bool) -> Void)?
    var unlock: ((UInt8) -> Void)?
    var text: String?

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
}

@MainActor
private final class PolarisPageMenu: UITableViewController {
    struct Row: Decodable, Equatable {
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

    private struct MenuSizeKey: Equatable {
        let widthLimit: CGFloat
        let title: String
        let contentSizeCategory: UIContentSizeCategory
        let legibilityWeight: UILegibilityWeight
    }

    private var rows: [Row]
    private let perform: (Row.Action) -> Void
    private var measuredMenu: (key: MenuSizeKey, size: CGSize)?

    init(rows: [Row], perform: @escaping (Row.Action) -> Void) {
        self.rows = rows
        self.perform = perform
        super.init(style: .insetGrouped)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func applyRows(_ rows: [Row]) {
        guard self.rows != rows else { return }
        self.rows = rows
        measuredMenu = nil
        tableView.reloadData()
    }

    func preferredMenuSize(in space: CGSize, title: String, traits: UITraitCollection) -> CGSize {
        let category = traits.preferredContentSizeCategory
        let widthLimit = category.isAccessibilityCategory ? space.width : min(space.width, 300)
        let key = MenuSizeKey(widthLimit: widthLimit, title: title, contentSizeCategory: category,
                              legibilityWeight: traits.legibilityWeight)
        let size: CGSize
        if let measuredMenu, measuredMenu.key == key {
            size = measuredMenu.size
        } else {
            size = measureMenu(widthLimit: widthLimit, title: title, traits: traits)
            measuredMenu = (key, size)
        }
        // The current pane still bounds the popover when only the anchor's height changes.
        return CGSize(width: size.width, height: min(space.height, size.height))
    }

    private func measureMenu(widthLimit: CGFloat, title: String, traits: UITraitCollection) -> CGSize {
        let primary = UIFont.preferredFont(forTextStyle: .body, compatibleWith: traits)
        let secondary = UIFont.preferredFont(forTextStyle: .subheadline, compatibleWith: traits)
        let rowInsets = rows.map { row in
            // Account for the grouped table margins, the cell padding and any accessories.
            64 + (row.action.symbol == nil ? 0 : primary.lineHeight + 12)
                + (row.selected ? 28 : 0)
        }
        let rowWidths = zip(rows, rowInsets).map { row, insets in
            insets + max((row.title as NSString).size(withAttributes: [.font: primary]).width,
                         (row.detail as NSString).size(withAttributes: [.font: secondary]).width)
        }
        let headerWidth = (title as NSString).size(withAttributes: [.font: primary]).width + 112
        let wantedWidth = ceil(max(192, headerWidth, rowWidths.max() ?? 0))
        let width = min(wantedWidth, widthLimit)
        let bodyHeight = zip(rows, rowInsets).reduce(CGFloat.zero) { height, item in
            let (row, insets) = item
            let line = CGSize(width: max(1, width - insets), height: .greatestFiniteMagnitude)
            let titleHeight = (row.title as NSString).boundingRect(
                with: line, options: .usesLineFragmentOrigin, attributes: [.font: primary], context: nil).height
            let detailHeight = (row.detail as NSString).boundingRect(
                with: line, options: .usesLineFragmentOrigin, attributes: [.font: secondary], context: nil).height
            return height + max(52, ceil(titleHeight + detailHeight) + 24)
        }
        return CGSize(width: width, height: 88 + bodyHeight)
    }

    override func tableView(_ tableView: UITableView, numberOfRowsInSection section: Int) -> Int {
        rows.count
    }

    override func tableView(_ tableView: UITableView, cellForRowAt indexPath: IndexPath) -> UITableViewCell {
        let row = rows[indexPath.row]
        let cell = tableView.dequeueReusableCell(withIdentifier: "action")
            ?? UITableViewCell(style: .default, reuseIdentifier: "action")
        var content = UIListContentConfiguration.subtitleCell()
        content.text = row.title
        content.textProperties.numberOfLines = 0
        if !row.enabled { content.textProperties.color = .secondaryLabel }
        content.secondaryText = row.detail.isEmpty ? nil : row.detail
        content.secondaryTextProperties.numberOfLines = 0
        content.image = row.action.symbol.flatMap { UIImage(systemName: $0) }
        cell.contentConfiguration = content
        cell.selectionStyle = row.enabled ? .default : .none
        cell.accessoryType = row.selected ? .checkmark : .none
        cell.accessibilityTraits = row.enabled ? [.button] : [.button, .notEnabled]
        if row.selected { cell.accessibilityTraits.insert(.selected) }
        return cell
    }

    override func tableView(_ tableView: UITableView, didSelectRowAt indexPath: IndexPath) {
        tableView.deselectRow(at: indexPath, animated: true)
        guard rows.indices.contains(indexPath.row) else { return }
        let row = rows[indexPath.row]
        if row.enabled { perform(row.action) }
    }
}

@MainActor
final class PolarisSceneContent: UITabBarController, UITabBarControllerDelegate,
                                 UIPopoverPresentationControllerDelegate, UIGestureRecognizerDelegate {
    private let metal = PolarisMetalContent()
    private let cover = UIView()
    private let notice = UILabel()
    private let action = UIButton(type: .system)
    private let activityTabs = UISegmentedControl(items: ["", ""])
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
    private var floatingPageMenuButton: UIButton?
    private var pendingCloseAction: PolarisPageMenu.Row.Action?
    private var pairedPageItems: [UIBarButtonItem] = []
    private var pairedPageRows: [PolarisPageMenu.Row] = []
    private var pageMenuSheet: UINavigationController?
    private weak var pageMenuContent: PolarisPageMenu?
    private weak var pageMenuFocusTarget: UIView?
    private var pageMenuRoute: UInt8?
    private struct PageMenuDismissal {
        let action: PolarisPageMenu.Row.Action?
    }
    private enum PageMenuPhase {
        case presenting(PageMenuDismissal?)
        case presented
        case dismissing
    }
    private var pageMenuPhase: PageMenuPhase?
    private var pageMenuAnchor: (bounds: CGRect, frame: CGRect)?
    private var pageMenuPosture: [CGRect] = []
    private var settingPageMenu = false
    private var homeMenuPlaced = false
    @MainActor private final class NodeSheet {
        enum Phase: Equatable { case presenting, presented, dismissing }

        let card = SheetCardController()
        lazy var navigation = UINavigationController(rootViewController: card)
        let transitionCover = UIView()
        let source: (bounds: CGRect, x: CGFloat)?
        var phase = Phase.presenting
        var interrupted = false
        var afterDismiss: (() -> Void)?
        var height: CGFloat = 0
        var posture: [CGRect] = []

        init(source: (bounds: CGRect, x: CGFloat)?) { self.source = source }
    }
    private var hasDuoHinge = false
    private var pendingNodeSheet: NodeSheet?
    private var nodeSheet: NodeSheet?
    private var nodePagePicture: UIView?
    private var nodePagePictureStyle: UIUserInterfaceStyle?
    private var nodePageBlur: UIViewPropertyAnimator?
    private var restoreNodeSheet = false
    // The system rail and the Slint page share one canvas, including during host changes.
    private static let pageFill = UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 10 / 255.0, green: 16 / 255.0, blue: 23 / 255.0, alpha: 1)
            : UIColor(red: 242 / 255.0, green: 245 / 255.0, blue: 249 / 255.0, alpha: 1)
    }
    private static let nodeSheetFill = UIColor { traits in
        traits.userInterfaceStyle == .dark
            ? UIColor(red: 19 / 255.0, green: 26 / 255.0, blue: 34 / 255.0, alpha: 1)
            : UIColor(red: 252 / 255.0, green: 253 / 255.0, blue: 1, alpha: 1)
    }
    private lazy var detailBackGesture: UIScreenEdgePanGestureRecognizer = {
        let gesture = UIScreenEdgePanGestureRecognizer(target: self, action: #selector(completeDetailBack(_:)))
        gesture.edges = .left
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
    private var guideTop: NSLayoutConstraint?
    private var guideLeft: NSLayoutConstraint?
    private var guideRight: NSLayoutConstraint?
    private var activityTrack: (center: NSLayoutConstraint, left: NSLayoutConstraint, right: NSLayoutConstraint)?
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
        return canInteractWithApp && presentedViewController == nil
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
        present(alert, animated: true)
        alert.presentationController?.delegate = self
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
                    if let self, self.hasDuoHinge, update.hinge == nil {
                        _ = polaris_ios_surface_cancel_node_sheet(self.id, true)
                    }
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
        activityTabs.selectedSegmentIndex = 0
        activityTabs.translatesAutoresizingMaskIntoConstraints = false
        activityTabs.addTarget(self, action: #selector(selectActivity), for: .valueChanged)
        metal.addGestureRecognizer(detailBackGesture)
        configureCover()
        metal.onWindowAttached = { [weak self] in self?.view.setNeedsLayout() }
        metal.shouldDrawContent = { [weak self] in self?.prepareNodeSheetFrame() ?? false }
        metal.onFirstFrame = { [weak self] in self?.firstContentFrame() }
        metal.onFrame = { [weak self] in self?.framePresented() }
        metal.onFailure = { [weak self] in self?.surfaceFailed() }
        metal.contentAdmission = { [weak self] in
            guard let self else { return false }
            return self.presentedViewController == nil || self.nodeSheetAcceptsInput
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

    private func invalidateSystemPosture() {
        detailBack = nil
        metal.systemPostureDidChange()
        view.setNeedsLayout()
    }

    private func configureCover() {
        cover.backgroundColor = .systemBackground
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
        // UILaunchScreen owns the launch mark. The reading pane can move
        // when the rail appears, so only retry controls follow that pane.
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

    func connect() -> Bool {
        loadViewIfNeeded()
        guard metal.connect() else {
            showCover(retry: true)
            return false
        }
        refreshAppearance(startup: true)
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
        polaris_ios_scene_activity(id, 1)
    }

    func forwardContentKey(_ key: UIKey) -> Bool {
        if nodeSheetAcceptsInput { return metal.forwardHardwareKey(key) }
        if key.keyCode == .keyboardEscape, key.modifierFlags.isEmpty {
            if let alert = vpnActionAlert, presentedViewController === alert {
                finishVpnAction(confirmed: false, dismiss: true)
                return true
            }
            if let sheet = pageMenuSheet, presentedViewController === sheet {
                dismissPageMenu()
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

    func suspend(background: Bool = false) {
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
            dismissPageMenu()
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
                if tab.hasVisiblePlacement { showPageMenu(from: tab.frame(in: view)) }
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
        let route = index == 3 && activityTabs.selectedSegmentIndex == 1 ? 5 : index
        polaris_ios_surface_navigate(id, UInt8(route))
        reflectSelectedDestination()
        updatePageCommands()
    }

    @objc private func selectActivity() {
        guard canInteractWithApp, metal.superview === pages[3].viewIfLoaded else { return }
        selectDestination(3)
    }

    /// The Rust page can change after a rule hit, a connection detail, or
    /// Settings navigation. Show its native destination without asking Rust
    /// to navigate again and resetting that page's focus or selection.
    private func reflectSelectedDestination() {
        guard canInteractWithApp, !reflectingDestination, nodeSheet == nil else { return }
        let route = Int(polaris_ios_surface_selected_page(id))
        let index = route == 5 ? 3 : route
        guard pages.indices.contains(index) else { return }
        if metal.superview !== pages[index].viewIfLoaded {
            dismissPageMenu()
        }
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
        if index == 3 {
            let segment = route == 5 ? 1 : 0
            if activityTabs.selectedSegmentIndex != segment {
                activityTabs.selectedSegmentIndex = segment
            }
        }
        moveContent(to: pages[index])
    }

    private func moveContent(to controller: UIViewController?) {
        guard let page = controller?.view, metal.superview !== page else { return }
        metal.finishComposition()
        dockedKeyboardBottom.isActive = false
        NSLayoutConstraint.deactivate(contentConstraints)
        activityTrack = nil
        activityTabs.removeFromSuperview()
        metal.removeFromSuperview()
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
        contentConstraints = [left, right, lowerLimit, bottom]
        if controller === pages[3] {
            page.addSubview(activityTabs)
            let top = activityTabs.topAnchor.constraint(equalTo: safe.topAnchor)
            let center = activityTabs.centerXAnchor.constraint(equalTo: safe.centerXAnchor)
            let left = activityTabs.leftAnchor.constraint(greaterThanOrEqualTo: safe.leftAnchor, constant: 12)
            let right = activityTabs.rightAnchor.constraint(lessThanOrEqualTo: safe.rightAnchor, constant: -12)
            guideTop = top
            activityTrack = (center, left, right)
            contentConstraints += [top, center, left, right,
                                   metal.topAnchor.constraint(equalTo: activityTabs.bottomAnchor, constant: 8)]
        } else {
            guideTop = nil
            contentConstraints.append(metal.topAnchor.constraint(equalTo: page.topAnchor))
        }
        updateContentGuide()
        NSLayoutConstraint.activate(contentConstraints)
    }

    private func updateContentGuide() {
        guard let page = metal.superview, let window = page.window, window === view.window,
              nodeSheet?.card.slot !== page, metal.isDescendant(of: view) else { return }
        // The tab's keyboard guide can collapse at the top during a rotation.
        // Use the scene's docked guide once the selected page shares its hierarchy.
        if !dockedKeyboardBottom.isActive { dockedKeyboardBottom.isActive = true }
        let safe = page.safeAreaLayoutGuide.layoutFrame
        var unobscured = safe
        if #available(iOS 27.0, *), let source = contentLayoutGuide.owningView, source.window === window {
            let area = page.convert(contentLayoutGuide.layoutFrame, from: source).intersection(page.bounds)
            unobscured = safe.intersection(area)
            // A vertical bar already contains the status items. Its top safe
            // inset is not an additional header on the adjacent page.
            if #available(iOS 27.1, *), !unobscured.isEmpty,
               traitCollection.verticalBarEdge != .unspecified {
                unobscured.size.height = unobscured.maxY - area.minY
                unobscured.origin.y = area.minY
            }
        }
        // UIKit can temporarily report an empty guide during a fold or tab
        // move. Wait for attached geometry before replacing these constraints.
        guard !unobscured.isEmpty, !unobscured.isInfinite else { return }
        metal.pageContent = unobscured
        var offsets = [(guideTop, unobscured.minY - safe.minY),
                       (guideLeft, unobscured.minX - safe.minX), (guideRight, unobscured.maxX - safe.maxX)]
        if let activityTrack {
            // The tab controller's content guide may still span an internal division.
            let layout = ViewportGeometry.contentPanes(in: unobscured,
                avoiding: ActiveReservedViewportRegion.capture(in: page),
                leftToRight: metal.effectiveUserInterfaceLayoutDirection != .rightToLeft)
            let track = layout.verticalDivision ? layout.reading ?? .zero : unobscured
            let margin = min(12, track.width / 2)
            offsets += [(activityTrack.center, track.midX - safe.midX),
                        (activityTrack.left, track.minX - safe.minX + margin),
                        (activityTrack.right, track.maxX - safe.maxX - margin)]
        }
        for (constraint, offset) in offsets where constraint?.constant != offset {
            constraint?.constant = offset
        }
    }

    private func updateSettingsBack() {
        guard #available(iOS 27.1, *), !settingNativeBack else { return }
        settingNativeBack = true
        defer { settingNativeBack = false }
        guard canInteractWithApp, selectedTab?.identifier == Self.destinationKeys.last,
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

    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        guard gestureRecognizer === detailBackGesture else { return true }
        detailBack = nil
        guard canInteractWithApp, presentedViewController == nil,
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
        let inward = detailBackGesture.edges == .right ? -speed.x : speed.x
        return inward > abs(speed.y)
    }

    @objc private func completeDetailBack(_ gesture: UIScreenEdgePanGestureRecognizer) {
        switch gesture.state {
        case .cancelled, .failed:
            detailBack = nil
        case .ended:
            let back = detailBack
            detailBack = nil
            let offset = gesture.translation(in: metal)
            let inward = gesture.edges == .right ? -offset.x : offset.x
            guard let back, canInteractWithApp, presentedViewController == nil, metal.detailBackEpoch == back.epoch,
                  inward >= 72, inward >= 1.5 * abs(offset.y),
                  polaris_ios_surface_detail_back(id, back.scope) else { return }
            reflectSelectedDestination()
            updatePageCommands()
        default:
            break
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
            if tabBar.accessibilityElementsHidden != blocked { tabBar.accessibilityElementsHidden = blocked }
            if tabBar.isUserInteractionEnabled == blocked { tabBar.isUserInteractionEnabled = !blocked }
        }
        if activityTabs.superview != nil {
            let enabled = canSelectDestination
            if activityTabs.isEnabled != enabled { activityTabs.isEnabled = enabled }
        }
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

    private func updatePageMenu() {
        guard #available(iOS 27.1, *), !settingPageMenu else { return }
        settingPageMenu = true
        var visibleLauncher = false
        var floatingPlacement: (frame: CGRect, overlap: CGFloat)?
        var placedNetworkCard = false
        let isHome = polaris_ios_surface_selected_page(id) == 0
        let menuReady = polaris_ios_page_menu_available(id)
        defer {
            let source = floatingPlacement?.frame ?? (visibleLauncher ?
                pageMenuItem?.frame(in: view) ?? tab(forIdentifier: Self.pageMenuIdentifier)?.frame(in: view) : nil)
            let rect = source.map { metal.convert($0, from: view) } ?? .zero
            let anchor = PolarisSlintRect(x: Float(rect.minX), y: Float(rect.minY),
                                         width: Float(rect.width), height: Float(rect.height))
            let placed = polaris_ios_surface_set_page_menu(id, anchor, floatingPlacement != nil,
                Float(floatingPlacement?.overlap ?? 0))
            let home = placed && isHome
            if home != homeMenuPlaced {
                homeMenuPlaced = home
                // The first frame may still contain the inline mode selector.
                if !cover.isHidden && readyFrame && currentMode == .open {
                    metal.waitForNextFrame()
                }
            }
            if let floatingPlacement, placed, menuReady, canInteractWithApp {
                showFloatingPageMenuButton(at: floatingPlacement.frame)
            } else if floatingPageMenuButton?.isHidden == false {
                floatingPageMenuButton?.isHidden = true
            }
            if let sheet = pageMenuSheet { placePageMenu(sheet) }
            if !placedNetworkCard { _ = polaris_ios_surface_set_network_card_actions(id, false) }
            settingPageMenu = false
        }
        if let sheet = pageMenuSheet {
            if case .presented = pageMenuPhase, let menu = pageMenuContent {
                let rows = currentPageMenuRows()
                if pageMenuRoute == polaris_ios_surface_selected_page(id), !rows.isEmpty {
                    menu.applyRows(rows)
                    let title = localized("navMore")
                    if let item = sheet.topViewController?.navigationItem, item.title != title {
                        item.title = title
                    }
                } else {
                    dismissPageMenu()
                }
            }
        }
        let pageCommands = polaris_ios_surface_destination_allowed(id)
        let appSettings = pageCommands && canOpenAppSettings
        // Establish where the Home selector belongs before its live options arrive.
        // The first frame containing modes must already know who draws the control.
        guard contentIsUnlocked, cover.isHidden || isHome,
              appSettings || menuReady || (isHome && pageCommands),
              let navigation = selectedTab?.viewController as? UINavigationController,
              let page = navigation.topViewController?.viewIfLoaded, let window = page.window,
              window === view.window, metal.superview === page else {
            clearPageMenuNavigation()
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            return
        }
        let title = localized("navMore")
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
        }
        if !pageCommands, presentedViewController == nil, vertical,
           regions.contains(where: { $0.kind == .division }),
           let close = readPageMenuRows().first, close.action.kind == "pending_close" {
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            placePendingClose(close, navigation: navigation, page: page, window: window, regions: regions)
            return
        }
        guard pageCommands else {
            clearPageMenuNavigation()
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            return
        }
        let wide = window.bounds.width > window.bounds.height && safe.width >= 600 && safe.height >= tap
        if vertical || wide || appSettings {
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            let route = polaris_ios_surface_selected_page(id)
            if route == 3 || route == 5 {
                let steps = readPageMenuRows().filter { $0.action.kind == "page" }
                if steps.count == 2 {
                    _ = placePairedPageActions(steps, navigation: navigation, page: page, window: window, regions: regions)
                    return
                }
            }
            if pageMenuNavigation !== navigation || pageMenuItem == nil || pendingCloseAction != nil {
                clearPageMenuNavigation()
                let item = UIBarButtonItem(title: title, image: UIImage(systemName: "ellipsis"),
                                           primaryAction: UIAction { [weak self] _ in self?.showPageMenu() })
                item.axisBehavior = .verticalPreferred
                item.isEnabled = false
                navigation.topViewController?.navigationItem.setRightBarButton(item, animated: false)
                navigation.setNavigationBarHidden(false, animated: false)
                pageMenuNavigation = navigation
                pageMenuItem = item
                navigation.view.layoutIfNeeded()
            }
            pageMenuItem?.accessibilityLabel = title
            let frame = pageMenuItem?.frame(in: page) ?? .zero
            let visible = navigation.navigationBar.window === window && !frame.isEmpty &&
                !frame.isInfinite && window.bounds.contains(window.convert(frame, from: page)) &&
                !regions.contains(where: { $0.frame.intersects(frame) })
            let enabled = visible && (appSettings || menuReady)
            if pageMenuItem?.isEnabled != enabled { pageMenuItem?.isEnabled = enabled }
            visibleLauncher = visible
            return
        }

        clearPageMenuNavigation()
        let bottomBand = CGRect(x: safe.minX, y: safe.maxY - tap, width: safe.width, height: tap)
        let divisions = regions.filter { $0.kind == .division }.map(\.frame)
        let flat = divisions.isEmpty && traitCollection.verticalSizeClass == .regular
        if safe.width < 600, flat, traitCollection.userInterfaceIdiom == .phone,
           window.bounds.width <= window.bounds.height {
            setCompanion(nil, identifier: Self.pageMenuIdentifier)
            floatingPlacement = floatingPageMenuPlacement(in: page, window: window, regions: regions, tap: tap)
            return
        }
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
            title: title, image: UIImage(systemName: "ellipsis"), identifier: Self.pageMenuIdentifier
        ) { _ in UIViewController() }
        if companion.title != title { companion.title = title }
        setCompanion(companion, identifier: Self.pageMenuIdentifier)
        visibleLauncher = companion.hasVisiblePlacement
    }

    @available(iOS 27.1, *)
    private func floatingPageMenuPlacement(in page: UIView, window: UIWindow,
                                           regions: [ActiveReservedViewportRegion], tap: CGFloat)
        -> (frame: CGRect, overlap: CGFloat)? {
        guard window.isKeyWindow, !isTabBarHidden, tabBar.isUserInteractionEnabled || !cover.isHidden,
              presentedViewController == nil || presentedViewController === pageMenuSheet,
              let guideView = contentLayoutGuide.owningView, guideView.window === window,
              tabs.count == Self.destinationKeys.count else { return nil }
        let keyboard = view.convert(window.keyboardLayoutGuide.layoutFrame, from: window)
        guard ViewportGeometry.keyboardVisibleBottom(in: view.bounds, keyboardFrame: keyboard) == view.bounds.height else {
            return nil
        }
        let tabFrames = tabs.compactMap { $0.frame(in: view) }
        let barFrame = tabBar.convert(tabBar.bounds, to: view)
        let bottomFrame: (CGRect) -> Bool = {
            !$0.isEmpty && !$0.isInfinite && self.view.bounds.contains($0) && $0.midY > self.view.bounds.midY
        }
        let barTop: CGFloat
        if tabFrames.count == tabs.count, tabFrames.allSatisfy(bottomFrame), let top = tabFrames.map(\.minY).min() {
            barTop = top
        } else if tabBar.window === window, !tabBar.isHidden, bottomFrame(barFrame) {
            barTop = barFrame.minY
        } else {
            return nil
        }

        let gap: CGFloat = 8
        let rootSafe = view.safeAreaLayoutGuide.layoutFrame
        let pageSafe = view.convert(page.safeAreaLayoutGuide.layoutFrame, from: page)
        let body = pageSafe.intersection(view.convert(contentLayoutGuide.layoutFrame, from: guideView))
        guard !body.isEmpty, !body.isInfinite else { return nil }
        let x = view.effectiveUserInterfaceLayoutDirection == .rightToLeft
            ? body.minX + gap : body.maxX - gap - tap
        let bottom = min(rootSafe.maxY, barTop - gap)
        let frame = CGRect(x: x, y: bottom - tap, width: tap, height: tap)
        let pageFrame = page.convert(frame, from: view)
        guard body.width >= tap + 2 * gap, frame.minY >= body.minY,
              rootSafe.contains(frame), !frame.intersects(keyboard),
              !regions.contains(where: { $0.frame.intersects(pageFrame) }) else { return nil }
        return (frame, max(0, body.maxY - frame.minY))
    }

    @available(iOS 27.1, *)
    private func showFloatingPageMenuButton(at frame: CGRect) {
        let button: UIButton
        if let existing = floatingPageMenuButton {
            button = existing
        } else {
            var configuration = UIButton.Configuration.glass()
            configuration.image = UIImage(systemName: "ellipsis")
            configuration.cornerStyle = .capsule
            button = UIButton(configuration: configuration, primaryAction: UIAction { [weak self] _ in
                guard let self else { return }
                updatePageMenu()
                guard let launcher = floatingPageMenuButton, !launcher.isHidden else { return }
                showPageMenu(from: launcher.frame)
            })
            button.accessibilityIdentifier = Self.pageMenuIdentifier
            floatingPageMenuButton = button
            view.addSubview(button)
        }
        let title = localized("navMore")
        if button.accessibilityLabel != title { button.accessibilityLabel = title }
        if button.frame != frame { button.frame = frame }
        if button.isHidden { button.isHidden = false }
        if view.subviews.last !== button { view.bringSubviewToFront(button) }
    }

    @available(iOS 27.1, *)
    private func placePendingClose(_ row: PolarisPageMenu.Row, navigation: UINavigationController,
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

    private func performPendingClose(_ action: PolarisPageMenu.Row.Action) -> Bool {
        guard canInteractWithApp, presentedViewController == nil, pendingCloseAction == action else { return false }
        updatePageMenu()
        guard pendingCloseAction == action, pageMenuItem?.isEnabled == true,
              submitPageMenuAction(action) else { return false }
        updatePageCommands()
        return true
    }

    @available(iOS 27.1, *)
    private func placePairedPageActions(_ rows: [PolarisPageMenu.Row], navigation: UINavigationController,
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
        if nativeBack == nil || pageMenuNavigation !== settingsNavigation {
            pageMenuNavigation?.setNavigationBarHidden(true, animated: false)
        }
        pageMenuNavigation?.topViewController?.navigationItem.setRightBarButtonItems(nil, animated: false)
        pageMenuNavigation = nil
        pageMenuItem = nil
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

    private func readPageMenuRows() -> [PolarisPageMenu.Row] {
        let reply = Reply()
        polaris_ios_page_menu_read(id, UInt(bitPattern: Unmanaged.passUnretained(reply).toOpaque()), Reply.textResult)
        guard let data = reply.text?.data(using: .utf8) else { return [] }
        return (try? JSONDecoder().decode([PolarisPageMenu.Row].self, from: data)) ?? []
    }

    @available(iOS 27.1, *)
    private func currentPageMenuRows() -> [PolarisPageMenu.Row] {
        guard canInteractWithApp, polaris_ios_surface_destination_allowed(id) else { return [] }
        if canOpenAppSettings {
            return [.init(action: .init(kind: "open_app_settings", id: nil, revision: nil, version: nil,
                                        stage: nil, list: nil, visit: nil, index: nil, direction: nil),
                          title: localized("openAppSettings"), detail: "", enabled: true, selected: false)]
        }
        return readPageMenuRows()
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
        let press = metal.takePressOrigin()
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
            guard sheet.phase != .dismissing else { return false }
            let height = hasDuoHinge ? CGFloat(polaris_ios_surface_node_sheet_height(id)) : 0
            if height == -1 { return metal.superview === sheet.card.slot }
            guard height.isFinite, height > 0 else {
                restoreNodeSheet = false
                dismissNodeSheet(sheet)
                return false
            }
            placeNodeSheet(sheet, height: height)
            return metal.superview === sheet.card.slot
        }
        guard canShowNodeSheet, view.window?.isKeyWindow == true, presentedViewController == nil else {
            discardPendingNodeSheet()
            return true
        }
        guard hasDuoHinge, pages.indices.contains(1),
              let page = pages[1].viewIfLoaded, metal.superview === page else {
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
            guard readyFrame else { return true }
            pendingNodeSheet = prepareNodeSheet(in: page, press: press)
        }
        guard height > 0, let sheet = pendingNodeSheet else { return true }
        pendingNodeSheet = nil
        showNodeSheet(sheet, height: height)
        return false
    }

    private func prepareNodeSheet(in page: UIView, press: CGPoint?) -> NodeSheet {
        let source = press.map { (bounds: view.bounds, x: view.convert($0, from: view.window).x) }
        // Capture the page before Slint's first measurement of the editor.
        // UIKit keeps this picture in the page hierarchy and dims it itself.
        clearNodePagePicture()
        let picture = UIView(frame: metal.frame)
        picture.backgroundColor = Self.pageFill
        picture.clipsToBounds = true
        picture.isUserInteractionEnabled = false
        picture.accessibilityElementsHidden = true
        if !restoreNodeSheet, let snapshot = metal.snapshotView(afterScreenUpdates: false) {
            snapshot.frame = picture.bounds
            picture.addSubview(snapshot)
            nodePagePictureStyle = view.traitCollection.userInterfaceStyle
            if !UIAccessibility.isReduceTransparencyEnabled {
                let veil = UIVisualEffectView(effect: nil)
                veil.frame = picture.bounds
                snapshot.addSubview(veil)
                // UIKit supplies the dimming. Keep just the beginning of its material transition.
                let blur = UIViewPropertyAnimator(duration: 1, curve: .linear) {
                    veil.effect = UIBlurEffect(style: .systemUltraThinMaterial)
                }
                blur.fractionComplete = 0.10
                nodePageBlur = blur
            }
        }
        page.insertSubview(picture, aboveSubview: metal)
        nodePagePicture = picture
        return NodeSheet(source: source)
    }

    @available(iOS 27.1, *)
    private func showNodeSheet(_ sheet: NodeSheet, height: CGFloat) {
        let card = sheet.card
        let navigation = sheet.navigation
        navigation.modalPresentationStyle = .formSheet
        navigation.isModalInPresentation = true
        navigation.setNavigationBarHidden(true, animated: false)
        navigation.view.backgroundColor = Self.nodeSheetFill
        navigation.view.accessibilityViewIsModal = true
        navigation.view.semanticContentAttribute = view.semanticContentAttribute
        card.view.backgroundColor = Self.nodeSheetFill
        card.pageWidth.constant = 560
        card.close = { [weak self] in
            guard let self, nodeSheetAcceptsInput else { return }
            metal.finishComposition()
            _ = polaris_ios_surface_cancel_node_sheet(id, false)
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
        metal.removeFromSuperview()
        metal.frame = .zero
        polaris_ios_surface_set_node_sheet(id, true)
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
        sheet.phase = .dismissing
        // The editor model has already closed. Keep its last drawable with the
        // UIKit sheet until the dismissal finishes, never across a privacy cover.
        if !sheet.interrupted, metal.superview === sheet.card.slot,
           let picture = metal.snapshotView(afterScreenUpdates: false) {
            picture.frame = metal.frame
            picture.isUserInteractionEnabled = false
            picture.accessibilityElementsHidden = true
            sheet.card.slot.addSubview(picture)
        }
        metal.finishComposition()
        metal.canReceiveInput = false
        dismiss(animated: !sheet.interrupted) { [weak self, weak sheet] in
            guard let self, let sheet, nodeSheet === sheet else { return }
            nodeSheet = nil
            defer { sheet.afterDismiss?() }
            guard id != 0 else { return }
            guard metal.superview === sheet.card.slot else {
                clearNodePagePicture()
                revealIfReady()
                return
            }
            polaris_ios_surface_set_node_sheet(id, false)
            metal.waitForNextFrame()
            metal.removeFromSuperview()
            metal.frame = .zero
            moveContent(to: pages[1])
            if let picture = nodePagePicture { picture.superview?.bringSubviewToFront(picture) }
            reflectSelectedDestination()
        }
    }

    private func clearNodePagePicture() {
        nodePageBlur?.stopAnimation(true)
        nodePageBlur = nil
        nodePagePicture?.removeFromSuperview()
        nodePagePicture = nil
        nodePagePictureStyle = nil
    }

    private func discardPendingNodeSheet() {
        guard pendingNodeSheet != nil else { return }
        pendingNodeSheet = nil
        clearNodePagePicture()
    }

    private func firstContentFrame() {
        if let sheet = nodeSheet {
            if metal.superview === sheet.card.slot && !sheet.interrupted {
                sheet.transitionCover.removeFromSuperview()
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

    @available(iOS 27.1, *)
    private func showPageMenu(from launcher: CGRect? = nil) {
        guard canPresentPolarisDocument, pageMenuSheet == nil,
              polaris_ios_surface_destination_allowed(id) else { return }
        if polaris_ios_surface_toggle_page_tools(id, hasDuoHinge) { return }
        let rows = currentPageMenuRows()
        guard !rows.isEmpty else { return }
        let source = launcher ?? pageMenuItem?.frame(in: view)
        if let source, !source.isEmpty, !source.isInfinite, view.bounds.contains(source) {
            pageMenuAnchor = (view.bounds, source)
            if let focused = UIFocusSystem.focusSystem(for: view)?.focusedItem as? UIView,
               focused.window === view.window, view.convert(focused.bounds, from: focused).intersects(source) {
                pageMenuFocusTarget = focused
            }
        }
        // Commit pending TextKit edits before giving UIKit the only active responder.
        metal.finishComposition()
        metal.canReceiveInput = false
        let card = SheetCardController()
        let menu = PolarisPageMenu(rows: rows) { [weak self] action in self?.performPageMenu(action) }
        let navigation = UINavigationController(rootViewController: card)
        if rows.count <= 6, let anchor = pageMenuAnchor {
            navigation.modalPresentationStyle = .popover
            if let popover = navigation.popoverPresentationController {
                popover.delegate = self
                // UIKit can replace the native button across a size transition.
                // Keep a host-view anchor and update it from the current launcher.
                popover.sourceView = view
                popover.sourceRect = anchor.frame
                popover.permittedArrowDirections = [.up, .down]
            }
        } else {
            navigation.modalPresentationStyle = .formSheet
            navigation.presentationController?.delegate = self
        }
        navigation.view.accessibilityViewIsModal = true
        navigation.view.semanticContentAttribute = view.semanticContentAttribute
        navigation.navigationBar.semanticContentAttribute = view.semanticContentAttribute
        card.navigationItem.title = localized("navMore")
        card.close = { [weak self] in self?.dismissPageMenu() }
        let close = UIBarButtonItem(image: UIImage(systemName: "xmark"),
                                    primaryAction: UIAction { [weak self] _ in self?.dismissPageMenu() })
        close.accessibilityLabel = localized("navClose")
        card.navigationItem.leftBarButtonItem = close
        card.loadViewIfNeeded()
        card.addChild(menu)
        menu.view.translatesAutoresizingMaskIntoConstraints = false
        card.slot.addSubview(menu.view)
        card.pageWidth.constant = 560
        NSLayoutConstraint.activate([
            menu.view.leadingAnchor.constraint(equalTo: card.slot.leadingAnchor),
            menu.view.trailingAnchor.constraint(equalTo: card.slot.trailingAnchor),
            menu.view.topAnchor.constraint(equalTo: card.slot.topAnchor),
            menu.view.bottomAnchor.constraint(equalTo: card.slot.bottomAnchor),
        ])
        menu.didMove(toParent: card)
        pageMenuSheet = navigation
        pageMenuContent = menu
        pageMenuRoute = polaris_ios_surface_selected_page(id)
        pageMenuPhase = .presenting(nil)
        pageMenuPosture.removeAll()
        placePageMenu(navigation)
        present(navigation, animated: true) { [weak self, weak navigation] in
            // UIKit can ignore a dismissal made while a card is still arriving.
            DispatchQueue.main.async { [weak self, weak navigation] in
                guard let self, let navigation else { return }
                pageMenuDidPresent(navigation)
            }
        }
    }

    @available(iOS 27.1, *)
    private func placePageMenu(_ navigation: UINavigationController) {
        if case .dismissing = pageMenuPhase { return }
        if let popover = navigation.popoverPresentationController {
            placePagePopover(popover, navigation: navigation)
            return
        }
        guard let sheet = navigation.sheetPresentationController, view.window != nil else { return }
        let safe = view.safeAreaLayoutGuide.layoutFrame
        guard !safe.isEmpty, !safe.isInfinite, view.bounds.contains(safe) else { return }
        let divisions = ActiveReservedViewportRegion.capture(in: view).filter { $0.kind == .division }.map(\.frame)
        let posture = [view.bounds, safe] + divisions
        let edge = traitCollection.verticalBarEdge
        let placement = DuoSheetPlacement.resolve(divisions: divisions[...]) {
            if edge == .leading { return .besideBar(leading: true) }
            if edge == .trailing { return .besideBar(leading: false) }
            guard let anchor = pageMenuAnchor, anchor.bounds == view.bounds,
                  !divisions.contains(where: { $0.intersects(anchor.frame) }) else { return nil }
            return .pressed(x: anchor.frame.midX, leftToRight: view.effectiveUserInterfaceLayoutDirection == .leftToRight)
        }
        let preferred: UISheetPresentationController.Placement = switch placement {
        case .automatic: .automatic
        case .center: .center
        case .leading: .leading
        case .trailing: .trailing
        }
        if sheet.preferredPlacement != preferred { sheet.preferredPlacement = preferred }
        guard posture != pageMenuPosture else { return }
        pageMenuPosture = posture
        sheet.preferredCornerRadius = 40
        let available = DuoSheetPlacement.horizontalFold(in: divisions[...]).map {
            safe.maxY - $0.maxY
        }
        if let available, available > 0 {
            navigation.preferredContentSize = CGSize(width: 560, height: UIView.layoutFittingExpandedSize.height)
            sheet.detents = [.custom { context in min(available, context.maximumDetentValue) }]
        } else {
            navigation.preferredContentSize = CGSize(width: 560, height: 350)
            sheet.detents = [.medium()]
        }
    }

    private func placePagePopover(_ popover: UIPopoverPresentationController, navigation: UINavigationController) {
        let floating = floatingPageMenuButton.flatMap { $0.isHidden ? nil : $0.frame }
        guard let menu = pageMenuContent, let card = navigation.topViewController as? SheetCardController,
              let anchor = floating ?? pageMenuItem?.frame(in: view) ?? tab(forIdentifier: Self.pageMenuIdentifier)?.frame(in: view),
              !anchor.isEmpty, !anchor.isInfinite else { return }
        let regions = ActiveReservedViewportRegion.capture(in: view).filter { $0.kind == .division }
        let anchorPoint = CGPoint(x: anchor.midX, y: anchor.midY)
        let safe = view.safeAreaLayoutGuide.layoutFrame
        // A system bar can host the source beyond the content safe area.
        let frame = safe.contains(anchorPoint) ? safe : view.bounds
        let panes = ViewportGeometry.contentPanes(in: frame, avoiding: regions,
            leftToRight: view.effectiveUserInterfaceLayoutDirection != .rightToLeft).panes
        guard let pane = panes.first(where: { $0.contains(anchorPoint) }) else { return }
        let usable = pane.insetBy(dx: 8, dy: 8)
        let height = max(anchor.minY - usable.minY, usable.maxY - anchor.maxY) - 12
        guard usable.width > 0, height > 0 else { return }
        let margins = UIEdgeInsets(top: usable.minY - view.bounds.minY, left: usable.minX - view.bounds.minX,
                                  bottom: view.bounds.maxY - usable.maxY, right: view.bounds.maxX - usable.maxX)
        if popover.popoverLayoutMargins != margins { popover.popoverLayoutMargins = margins }
        if popover.sourceRect != anchor { popover.sourceRect = anchor }
        let size = menu.preferredMenuSize(in: CGSize(width: usable.width, height: height),
                                          title: localized("navMore"), traits: traitCollection)
        if card.pageWidth.constant != size.width { card.pageWidth.constant = size.width }
        if navigation.preferredContentSize != size { navigation.preferredContentSize = size }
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

    private func performPageMenu(_ action: PolarisPageMenu.Row.Action) {
        guard canInteractWithApp else { return }
        dismissPageMenu(performing: action)
    }

    private func pageMenuDidPresent(_ sheet: UINavigationController) {
        guard pageMenuSheet === sheet, case .presenting(let pending) = pageMenuPhase else { return }
        pageMenuPhase = .presented
        if !canInteractWithApp {
            dismissPageMenu()
        } else if let pending {
            dismissPageMenu(performing: pending.action)
        }
    }

    private func dismissPageMenu(performing action: PolarisPageMenu.Row.Action? = nil) {
        guard let sheet = pageMenuSheet else { return }
        let interactive = canInteractWithApp
        if !interactive {
            // The presentation container may not have been added to the window yet.
            sheet.viewIfLoaded?.isHidden = true
            sheet.viewIfLoaded?.accessibilityElementsHidden = true
            sheet.presentationController?.containerView?.isHidden = true
        }
        switch pageMenuPhase {
        case .presenting(let pending):
            if !interactive || pending == nil {
                pageMenuPhase = .presenting(PageMenuDismissal(action: interactive ? action : nil))
            }
        case .presented:
            pageMenuPhase = .dismissing
            let receipt = generation
            // Opening a sheet is one transition, without a trip back through the list.
            sheet.dismiss(animated: interactive) { [weak self, weak sheet] in
                guard let self, let sheet else { return }
                finishPageMenu(sheet, performing: interactive && generation == receipt ? action : nil)
            }
        case .dismissing, nil:
            break
        }
    }

    private func finishPageMenu(_ sheet: UIViewController, performing action: PolarisPageMenu.Row.Action?) {
        guard pageMenuSheet === sheet else { return }
        let route = pageMenuRoute
        let focusTarget = pageMenuFocusTarget
        pageMenuSheet = nil
        pageMenuContent = nil
        pageMenuFocusTarget = nil
        pageMenuRoute = nil
        pageMenuPhase = nil
        pageMenuAnchor = nil
        pageMenuPosture.removeAll()
        guard canInteractWithApp else { return }
        metal.canReceiveInput = true
        guard presentedViewController == nil, route == polaris_ios_surface_selected_page(id),
              polaris_ios_surface_destination_allowed(id) else { return }
        if let action {
            if action.kind == "open_app_settings" {
                guard canOpenAppSettings else { return }
                openApplicationSettings(attachment: id) { _ in }
                return
            }
            let accepted = submitPageMenuAction(action)
            if accepted && ["add_routing", "dismiss_details"].contains(action.kind) {
                return
            }
        }
        restorePageMenuFocus(to: focusTarget)
    }

    private func submitPageMenuAction(_ action: PolarisPageMenu.Row.Action) -> Bool {
        guard let data = try? JSONEncoder().encode(action),
              let value = String(data: data, encoding: .utf8) else { return false }
        return value.withCString { polaris_ios_page_menu_perform(id, $0) }
    }

    private func restorePageMenuFocus(to focusTarget: UIView?) {
        updatePageCommands()
        guard let window = view.window else { return }
        var restoredKeyboardFocus = false
        if let focusTarget, focusTarget.window === window, focusTarget.canBecomeFocused,
           let focusSystem = UIFocusSystem.focusSystem(for: focusTarget) {
            focusSystem.requestFocusUpdate(to: focusTarget)
            focusSystem.updateFocusIfNeeded()
            restoredKeyboardFocus = (focusSystem.focusedItem as? UIView) === focusTarget
        }
        let item = pageMenuItem ?? pairedPageItems.first(where: \.isEnabled)
        if let item, item.isEnabled, let bar = pageMenuNavigation?.navigationBar, bar.window === window {
            if !restoredKeyboardFocus { bar.setNeedsFocusUpdate() }
            UIAccessibility.post(notification: .layoutChanged, argument: item)
        } else if let button = floatingPageMenuButton, !button.isHidden, button.window === window {
            if !restoredKeyboardFocus { button.setNeedsFocusUpdate() }
            UIAccessibility.post(notification: .layoutChanged, argument: button)
        } else if #available(iOS 27.1, *), tab(forIdentifier: Self.pageMenuIdentifier)?.hasVisiblePlacement == true {
            if !restoredKeyboardFocus { tabBar.setNeedsFocusUpdate() }
            UIAccessibility.post(notification: .layoutChanged, argument: tabBar)
        } else if activityTabs.window === window, !activityTabs.isHidden {
            if !restoredKeyboardFocus { activityTabs.setNeedsFocusUpdate() }
            UIAccessibility.post(notification: .layoutChanged, argument: activityTabs)
        }
    }

    func adaptivePresentationStyle(for controller: UIPresentationController,
                                   traitCollection: UITraitCollection) -> UIModalPresentationStyle {
        controller is UIPopoverPresentationController ? .none : .automatic
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        if presentationController.presentedViewController === vpnActionAlert {
            finishVpnAction(confirmed: false)
            return
        }
        // A swipe may already be finishing when the scene asks to dismiss.
        // The first terminal callback consumes this sheet and any queued action.
        finishPageMenu(presentationController.presentedViewController, performing: nil)
    }

    private func refreshAppearance(force: Bool = false, startup: Bool = false) {
        guard id != 0 else { return }
        let currentAppearance = startup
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
        if let window = view.window, window.overrideUserInterfaceStyle != preferred {
            window.overrideUserInterfaceStyle = preferred
        }
        let current = preferred == .unspecified ? view.window?.windowScene?.traitCollection.userInterfaceStyle : preferred
        polaris_ios_surface_set_dark(id, current == .dark)
        language = currentAppearance.language
        let backEdge: UIRectEdge = language == 4 ? .right : .left
        if detailBackGesture.edges != backEdge {
            detailBack = nil
            detailBackGesture.edges = backEdge
        }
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
        for (index, page) in [3, 5].enumerated() {
            let reply = Reply()
            polaris_ios_tab_label(id, page, UInt(bitPattern: Unmanaged.passUnretained(reply).toOpaque()), Reply.textResult)
            activityTabs.setTitle(reply.text, forSegmentAt: index)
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
        let retry = retry || metal.needsRecovery
        currentMode = .unknown
        metal.waitForNextFrame()
        detailBack = nil
        view.bringSubviewToFront(cover)
        cover.isHidden = false
        interruptNodeSheet()
        updateCoverGuide()
        finishVpnAction(confirmed: false, dismiss: true)
        dismissPageMenu()
        metal.canReceiveInput = false
        polaris_ios_privacy_present(id, Privacy.unknown.rawValue, 0, 0)
        tabBar.accessibilityElementsHidden = true
        tabBar.isUserInteractionEnabled = false
        activityTabs.isHidden = true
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
        metal.canReceiveInput = nodeSheet == nil ? pageMenuSheet == nil : nodeSheetAcceptsInput
        let open = currentMode == .open
        tabBar.accessibilityElementsHidden = !open
        tabBar.isUserInteractionEnabled = open
        activityTabs.isHidden = !open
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
