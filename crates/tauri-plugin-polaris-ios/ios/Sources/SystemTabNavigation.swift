import UIKit
import WebKit

struct TabNavigationSnapshot: Decodable {
    struct Item: Decodable {
        let id: String
        let title: String
        let indicator: Indicator?

        enum Indicator: String, Decodable { case connected, error }
    }

    struct PageAction: Decodable {
        struct Item: Decodable {
            enum Kind: String, Decodable {
                case back, close, add, more, catalog, url, collapse, previous, next, routing, commands

                var symbol: String {
                    switch self {
                    case .back: return "chevron.backward"
                    case .close: return "xmark"
                    case .add: return "plus"
                    case .more, .commands: return "ellipsis"
                    case .catalog: return "books.vertical"
                    case .url: return "link"
                    case .collapse: return "chevron.up"
                    case .previous: return "chevron.backward"
                    case .next: return "chevron.forward"
                    case .routing: return "arrow.triangle.branch"
                    }
                }
            }

            let kind: Kind
            let label: String
            let disabled: Bool
            let value: String?
        }

        enum Placement: String, Decodable {
            case bottomCompanion = "bottom-companion"
            case overlayDismiss = "overlay-dismiss"
        }

        let id: String
        let rtl: Bool
        let items: [Item]
        let placement: Placement?

        func accepts(on selected: String) -> Bool {
            guard !id.isEmpty, items.allSatisfy({ !$0.label.isEmpty }) else { return false }
            if placement == .bottomCompanion {
                guard items.count == 1 else { return false }
                if items[0].kind == .back { return selected == "settings" }
                guard [.routing, .commands, .more, .add].contains(items[0].kind) else { return false }
            }
            if placement == .overlayDismiss { return items.map(\.kind) == [.back] || items.map(\.kind) == [.close] }
            switch items.map(\.kind) {
            case [.back], [.close]: return true
            case [.routing]: return selected == "home"
            case [.commands]: return selected == "nodes" || selected == "rules"
            case [.more], [.collapse]: return selected == "connections"
            case [.add]: return selected == "rules"
            case [.back, .add]: return selected == "rules"
            case [.add, .more]: return selected == "nodes" || selected == "rules"
            case [.url, .catalog]: return selected == "rules"
            case [.more, .next, .previous]:
                return selected == "connections" && items[1].value?.isEmpty == false && items[1].value == items[2].value
            default: return false
            }
        }
    }

    struct SheetBackdrop: Decodable {
        struct Footer: Decodable {
            let color: UInt32
            let left: Double
            let right: Double
        }

        let dimmed: UInt32
        let footer: Footer?
    }

    /// The Web sheet that UIKit presents on a foldable. Its state, drafts and
    /// nested layers stay in the document; only the chrome below is native.
    struct Card: Decodable {
        struct Button: Decodable {
            let label: String
            let disabled: Bool
            let danger: Bool
        }

        let title: String
        let back: Bool?
        let close: Button
        let cancel: Button?
        let submit: Button?
        let height: Double
        let color: UInt32
        /// Where the page was pressed. Absent when a bar button opened the card.
        let x: Double?
    }

    enum Theme: String, Decodable {
        case system, light, dark

        var interfaceStyle: UIUserInterfaceStyle {
            switch self {
            case .system: return .unspecified
            case .light: return .light
            case .dark: return .dark
            }
        }
    }

    let items: [Item]
    let selected: String
    let visible: Bool
    let locked: Bool
    let documentId: String
    let uiTheme: Theme
    let pageAction: PageAction?
    let sheetBackdrop: SheetBackdrop?
    let card: Card?
}

private extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(red: CGFloat((rgb >> 16) & 255) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                  blue: CGFloat(rgb & 255) / 255, alpha: 1)
    }
}

/// The part of the card below its navigation bar and above the keyboard. The
/// web view keeps the page's size in here and is only clipped, so the page
/// underneath never lays out again for a card.
final class SheetCardSlot: UIView {
    var didLayout: (() -> Void)?
    override func layoutSubviews() { super.layoutSubviews(); didLayout?() }
}

@MainActor
private final class TabPageController: UIViewController {
    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        (tabBarController as? SheetBackdropTabBarController)?.placeWebview()
    }
}

@MainActor
private final class SheetCardController: UIViewController {
    let slot = SheetCardSlot()
    private var bodyCover: UIView?
    var appearing: (() -> Void)?
    var dismissKind: String?
    var dismissButton: UIBarButtonItem?
    var submitButton: UIBarButtonItem?
    var hasKeyboard: Bool { slot.frame.maxY < view.bounds.maxY }
    private(set) lazy var pageWidth = slot.widthAnchor.constraint(lessThanOrEqualToConstant: 0)

    // Several layout passes can lend the WebView to the page before it paints
    // the card again. Keep just one picture until the body is ready.
    func coverBody() {
        guard bodyCover == nil, let picture = slot.snapshotView(afterScreenUpdates: false) else { return }
        picture.frame = slot.frame
        view.addSubview(picture)
        bodyCover = picture
    }

    func revealBody() {
        bodyCover?.removeFromSuperview()
        bodyCover = nil
    }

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
        if #available(iOS 27.1, *) {
            registerForTraitChanges(UITraitCollection.systemTraitsAffectingVerticalBarEdge) { (card: Self, _) in
                card.placeButtons(animated: false)
            }
        }
    }

    /// Submit ends a row of buttons. Folded upright, UIKit stands symbols in the
    /// column below the status area, and Submit heads that column.
    func placeButtons(animated: Bool) {
        var column = false
        if #available(iOS 27.1, *) { column = traitCollection.verticalBarEdge != .unspecified }
        let submitFirst = column && submitButton != nil
        let left = submitFirst ? submitButton : dismissButton, right = submitFirst ? dismissButton : submitButton
        // Setting a button again fades its glass out and back in.
        if navigationItem.leftBarButtonItem !== left { navigationItem.setLeftBarButton(left, animated: animated) }
        if navigationItem.rightBarButtonItem !== right { navigationItem.setRightBarButton(right, animated: animated) }
    }

    override func viewIsAppearing(_ animated: Bool) {
        super.viewIsAppearing(animated)
        placeButtons(animated: false)
        appearing?()
        appearing = nil
    }
}

// Two paint layers beneath the WebView: the dimmed window canvas and the
// card's continuation under its own span. Neither owns layout or hit testing.
@MainActor
private final class SheetBackdropTabBarController: UITabBarController {
    private let footerLayer = CALayer()
    private weak var webview: WKWebView?
    private var sheet: TabNavigationSnapshot.SheetBackdrop?

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        placeWebview()
        repaintBackdrop()
    }

    /// The web view fills the content area of its page. Constraints to that guide do
    /// not survive UIKit taking the page out of the window to rearrange its tabs.
    func placeWebview() {
        guard let webview, let page = webview.superview, page.next is TabPageController, page.window != nil else { return }
        let area = page.convert(contentArea, from: view)
        if !area.isEmpty, webview.frame != area { webview.frame = area }
    }

    /// Beside the bars, and down to the bottom edge. The safe area tells the document
    /// what the home indicator and a bottom tab bar cover there.
    var contentArea: CGRect {
        guard #available(iOS 27.0, *), let owner = contentLayoutGuide.owningView else { return .zero }
        var area = view.convert(contentLayoutGuide.layoutFrame, from: owner)
        if !area.isEmpty { area.size.height = view.bounds.maxY - area.minY }
        return area
    }

    func setBackdrop(_ sheet: TabNavigationSnapshot.SheetBackdrop?, for webview: WKWebView) {
        self.webview = webview
        self.sheet = sheet
        repaintBackdrop()
    }

    func canvasColor(for webview: WKWebView) -> UIColor {
        let traits = overrideUserInterfaceStyle == .unspecified
            ? traitCollection : UITraitCollection(userInterfaceStyle: overrideUserInterfaceStyle)
        return (webview.themeColor ?? .systemBackground).resolvedColor(with: traits)
    }

    func repaintBackdrop() {
        guard let view = viewIfLoaded, let webview else { return }
        if footerLayer.superlayer == nil { view.layer.insertSublayer(footerLayer, at: 0) }
        let background = sheet.map { UIColor(rgb: $0.dimmed) } ?? canvasColor(for: webview)
        if view.backgroundColor != background {
            UIView.performWithoutAnimation { view.backgroundColor = background }
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard let footer = sheet?.footer, webview.isDescendant(of: view),
              footer.left >= 0, footer.right <= 1, footer.left < footer.right else {
            footerLayer.isHidden = true
            return
        }
        let content = webview.convert(webview.bounds, to: view)
        let bottom = CGRect(
            x: content.minX + content.width * CGFloat(footer.left), y: content.maxY,
            width: content.width * CGFloat(footer.right - footer.left),
            height: max(0, view.bounds.maxY - content.maxY)
        ).intersection(view.bounds)
        footerLayer.isHidden = bottom.isEmpty
        if !bottom.isEmpty {
            footerLayer.frame = bottom
            footerLayer.backgroundColor = UIColor(rgb: footer.color).cgColor
        }
    }
}

@MainActor
final class SystemTabNavigation: NSObject, UITabBarControllerDelegate, UIAdaptivePresentationControllerDelegate,
    UIGestureRecognizerDelegate {
    private static let symbols = [
        "home": "house",
        "nodes": "server.rack",
        "rules": "arrow.triangle.branch",
        "connections": "waveform.path.ecg",
        "settings": "gearshape",
    ]

    private static let bottomActionIdentifier = "polaris-page-action"

    private let controller = SheetBackdropTabBarController()
    let documentId: String
    private weak var webview: WKWebView?
    private weak var window: UIWindow?
    private weak var root: UIViewController?
    private weak var rootView: UIView?
    private weak var mountedPageView: UIView?
    private let originalSubviewIndex: Int
    private let originalUsesAutoresizingMask: Bool
    private let originalAutoresizingMask: UIView.AutoresizingMask
    private var rootConstraints: [NSLayoutConstraint] = []
    private var backgroundObservation: NSKeyValueObservation?
    private var managed = false
    private var applyingSnapshot = false
    private var tappedTab: String?
    private weak var pageActionNavigation: UINavigationController?
    private var pageActionID: String?
    private var pageBarItems: [UIBarButtonItem] = []
    private var bottomPageCommand: TabNavigationSnapshot.PageAction.Item?
    private var wantedPageAction: TabNavigationSnapshot.PageAction?
    private var wantedCard: TabNavigationSnapshot.Card?
    private var card: SheetCardController?
    private let cardBackdrop = UIVisualEffectView(effect: nil)
    private var cardBlur: UIViewPropertyAnimator?
    private var reduceTransparencyObservation: NSObjectProtocol?
    private var cardMoving = false
    private var pageSnapshot: UIView?
    /// The posture the page last laid out for.
    private var pagePosture: [CGRect] = []
    /// It also laid out around the keyboard of a field in the card.
    private var pageHasKeyboard = false
    private weak var cardSource: UIBarButtonItem?
    private var cardX: CGFloat?
    /// The size of the screen the card was pressed on.
    private var cardScreen: CGSize = .zero
    /// Outlives the request: UIKit still asks for the height while the card leaves.
    private var cardBodyHeight: CGFloat = 0

    static func canHost(_ webview: WKWebView) -> Bool {
        guard let window = webview.window, window.windowScene != nil,
              let root = window.rootViewController,
              NSStringFromClass(type(of: root)) == "TaoUIViewController",
              let rootView = root.viewIfLoaded, rootView === webview.superview else { return false }
        return rootView.window === window
    }

    static func accepts(_ snapshot: TabNavigationSnapshot) -> Bool {
        let ids = Set(snapshot.items.map(\.id))
        return snapshot.items.count == symbols.count && ids == Set(symbols.keys) &&
            ids.contains(snapshot.selected) && snapshot.items.allSatisfy { !$0.title.isEmpty } &&
            (snapshot.pageAction?.accepts(on: snapshot.selected) ?? true)
    }

    @available(iOS 27.0, *)
    init?(webview: WKWebView, snapshot: TabNavigationSnapshot) {
        guard Self.canHost(webview), let window = webview.window,
              let root = window.rootViewController, let rootView = root.viewIfLoaded,
              let index = rootView.subviews.firstIndex(of: webview) else { return nil }
        self.webview = webview
        documentId = snapshot.documentId
        self.window = window
        self.root = root
        self.rootView = rootView
        originalSubviewIndex = index
        originalUsesAutoresizingMask = webview.translatesAutoresizingMaskIntoConstraints
        originalAutoresizingMask = webview.autoresizingMask
        super.init()

        // Tao still owns the window's root view controller. UIKit owns the tab
        // bar, and each selected native tab hosts the same existing web view.
        controller.tabs = snapshot.items.map { item in
            let image = Self.symbols[item.id].flatMap { UIImage(systemName: $0) }
            return UITab(title: item.title, image: image, identifier: item.id) { _ in
                let navigation = UINavigationController(rootViewController: TabPageController())
                navigation.setNavigationBarHidden(true, animated: false)
                return navigation
            }
        }
        controller.overrideUserInterfaceStyle = snapshot.uiTheme.interfaceStyle
        controller.setTabBarHidden(!snapshot.visible, animated: false)
        root.addChild(controller)
        let tabView = controller.view
        guard let tabView else {
            controller.willMove(toParent: nil)
            controller.removeFromParent()
            return nil
        }
        // Seed the transition surfaces before inserting the native host.
        paintTransitionCanvas(webview)
        controller.setBackdrop(snapshot.sheetBackdrop, for: webview)
        backgroundObservation = webview.observe(\.themeColor, options: .new) { [weak self] _, _ in
            if Thread.isMainThread {
                MainActor.assumeIsolated { self?.refreshTransitionCanvas() }
            } else {
                DispatchQueue.main.async { [weak self] in self?.refreshTransitionCanvas() }
            }
        }
        let outside = UITapGestureRecognizer(target: self, action: #selector(pressOutside))
        outside.cancelsTouchesInView = false
        outside.delegate = self
        tabView.addGestureRecognizer(outside)
        tabView.translatesAutoresizingMaskIntoConstraints = false
        rootView.insertSubview(tabView, at: index)
        rootConstraints = Self.pin(tabView, to: rootView)
        NSLayoutConstraint.activate(rootConstraints)
        controller.didMove(toParent: root)

        guard apply(snapshot) else {
            detach()
            return nil
        }
        controller.delegate = self
        // Restore the light material before the first foreground frame. An
        // interruption without backgrounding only sends didActivate.
        NotificationCenter.default.addObserver(self, selector: #selector(refreshCardBackdrop(_:)),
            name: UIScene.willEnterForegroundNotification, object: window.windowScene)
        NotificationCenter.default.addObserver(self, selector: #selector(refreshCardBackdrop(_:)),
            name: UIScene.didActivateNotification, object: window.windowScene)
        reduceTransparencyObservation = NotificationCenter.default.addObserver(
            forName: UIAccessibility.reduceTransparencyStatusDidChangeNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.refreshCardBackdrop() }
        }
        if #available(iOS 27.1, *) {
            // Only a foldable reports a hinge. Other phones keep their Web sheets.
            tabView.addInteraction(UIHingeInteraction { [weak self] _, update in
                guard let self else { return }
                self.webview?.callAsyncJavaScript(
                    "if (window.__polarisIosViewport?.documentId === documentId) { window.__polarisIosPresentsCards = presents; window.dispatchEvent(new Event('polaris:ios-cards')); }",
                    arguments: ["documentId": self.documentId, "presents": update.hinge != nil], in: nil, in: .page, completionHandler: { _ in }
                )
            })
        }
    }

    @available(iOS 27.0, *)
    func apply(_ snapshot: TabNavigationSnapshot) -> Bool {
        guard snapshot.documentId == documentId, let webview, let rootView, let window, hasRoot else { return false }
        let byID = Dictionary(uniqueKeysWithValues: controller.tabs.map { ($0.identifier, $0) })
        guard let selected = byID[snapshot.selected] else { return false }
        applyingSnapshot = true
        defer { applyingSnapshot = false }

        // Hiding the bar for a sheet is not a theme change. Keep the canvas
        // dark even before the WebView sends the sheet paint or rotates.
        let style = snapshot.uiTheme.interfaceStyle
        if controller.overrideUserInterfaceStyle != style {
            controller.overrideUserInterfaceStyle = style
        }
        paintTransitionCanvas(webview)
        controller.setBackdrop(snapshot.visible ? nil : snapshot.sheetBackdrop, for: webview)

        let orderedTabs = snapshot.items.compactMap { item -> UITab? in
            guard let tab = byID[item.id] else { return nil }
            if tab.title != item.title {
                tab.title = item.title
            }
            if item.id == "home" {
                // Keep the tab glyph and its rendered frame stable. UIKit owns the status badge.
                let badge: String?
                switch item.indicator {
                case .connected: badge = "✓"
                case .error: badge = "!"
                case nil: badge = nil
                }
                if tab.badgeValue != badge { tab.badgeValue = badge }
            }
            return tab
        }
        if controller.tabs.filter({ $0.identifier != Self.bottomActionIdentifier }).map(\.identifier) != orderedTabs.map(\.identifier) {
            removePageAction()
            controller.setTabs(orderedTabs, animated: false)
        }
        if controller.isTabBarHidden == snapshot.visible {
            controller.setTabBarHidden(!snapshot.visible, animated: !snapshot.locked)
        }
        controller.tabBar.isUserInteractionEnabled = snapshot.visible
        controller.tabBar.accessibilityElementsHidden = !snapshot.visible

        if controller.selectedTab !== selected {
            controller.selectedTab = selected
            carryPageAction()
        }
        rootView.layoutIfNeeded()
        let guide = controller.contentLayoutGuide
        guard controller.selectedTab === selected, selected.tabBarController === controller,
              let navigation = selected.viewController as? UINavigationController,
              let pageView = navigation.topViewController?.viewIfLoaded, pageView.window === window,
              let guideView = guide.owningView,
              let tabView = controller.viewIfLoaded,
              guideView === tabView || guideView.isDescendant(of: tabView) else { return false }
        // A locked document must cover the whole page immediately. Pictures of the
        // previous page, still fading or waiting for the page to settle, and an
        // animated dismissal would paint the page and sheet over the lock.
        if snapshot.locked {
            for picture in pageView.subviews where picture !== webview { picture.removeFromSuperview() }
            pageSnapshot = nil
            if card != nil {
                // UIKit may still be animating the sheet out or holding it for a turn.
                card?.navigationController?.presentationController?.containerView?.isHidden = true
                mount(webview, in: pageView)
                webview.alpha = 0
                discardCard()
                callCard("settle", [:]) { [weak webview, weak pageView] in
                    if webview?.superview === pageView { webview?.alpha = 1 }
                }
            }
        }
        let inCard = webview.superview is SheetCardSlot
        if !inCard { mount(webview, in: pageView) }
        rootView.layoutIfNeeded()
        controller.placeWebview()
        // While the device unfolds, UIKit reports an empty content area for a moment.
        managed = webview.window === window && (inCard || webview.superview === pageView) &&
            controller.isTabBarHidden == !snapshot.visible && (managed || !guide.layoutFrame.isEmpty)
        controller.repaintBackdrop()
        // The page's own buttons stay in place, dimmed by UIKit under the card.
        wantedPageAction = managed ? snapshot.pageAction : nil
        if !inCard { syncPageAction() }
        wantedCard = managed ? snapshot.card : nil
        syncCard()
        return managed
    }

    @available(iOS 27.0, *)
    private func mount(_ webview: WKWebView, in pageView: UIView) {
        guard webview.superview !== pageView else { return }
        webview.alpha = 1
        webview.translatesAutoresizingMaskIntoConstraints = true
        webview.autoresizingMask = []
        pageView.addSubview(webview)
        mountedPageView = pageView
        controller.placeWebview()
    }

    @available(iOS 27.0, *)
    private var selectedPageView: UIView? {
        (controller.selectedTab?.viewController as? UINavigationController)?.topViewController?.view
    }

    // MARK: Card

    @available(iOS 27.0, *)
    private func syncCard() {
        guard !cardMoving else { return }
        switch (card, wantedCard) {
        case (nil, let wanted?): presentCard(wanted)
        case (_?, nil): dismissCard()
        case (let card?, let wanted?): update(card, with: wanted, animated: true)
        case (nil, nil): break
        }
    }

    @available(iOS 27.0, *)
    private func presentCard(_ wanted: TabNavigationSnapshot.Card) {
        let card = SheetCardController()
        let navigation = UINavigationController(rootViewController: card)
        navigation.modalPresentationStyle = .formSheet
        // The document decides: it may first ask about an unsaved draft.
        navigation.isModalInPresentation = true
        navigation.presentationController?.delegate = self
        if let sheet = navigation.sheetPresentationController {
            cardX = webview.flatMap { webview in
                wanted.x.map { webview.convert(CGPoint(x: $0, y: 0), to: controller.view).x }
            } ?? cardSource?.frame(in: controller.view)?.midX
            cardScreen = controller.view.bounds.size
            sheet.preferredPlacement = cardPlacement
            // The automatic radius turns square while the card slides out.
            sheet.preferredCornerRadius = 40
            sheet.detents = [.custom { [weak self] context in
                guard let self, let view = self.controller.view else { return nil }
                let height = min(self.cardHeight, context.maximumDetentValue)
                guard let fold = self.laptopFold else { return height }
                // UIKit leaves the height of the status area free below a card too.
                return min(height, view.bounds.maxY - view.safeAreaInsets.top - fold.maxY)
            }]
        }
        // A bar button chooses the pane, not a separate zoom transition.
        cardSource = nil
        self.card = card
        cardMoving = true
        update(card, with: wanted, animated: false)
        card.appearing = { [weak self, weak card] in
            guard let self, let card, self.card === card else { return }
            self.pagePosture = self.posture
            self.pageHasKeyboard = false
            self.moveWebview(into: card)
        }
        controller.present(navigation, animated: true) { [weak self] in
            // A card dismissed inside this callback never finishes leaving.
            DispatchQueue.main.async {
                // UIKit ignored detach() while the card was still arriving.
                guard let self, self.card === card else { return card.dismiss(animated: false) }
                self.cardMoving = false
                self.syncCard()
            }
        }
    }

    private func placeCardBackdrop(for card: SheetCardController) {
        guard let presentation = card.navigationController?.presentationController,
              let container = presentation.containerView, cardBackdrop.superview !== container,
              let presented = presentation.presentedView,
              let cardLayer = sequence(first: presented, next: { $0.superview })
                .first(where: { $0.superview === container }) else { return }
        // The presentation spans the page snapshot and bars. UIKit still owns
        // the dimming and outside touches, and the window's privacy cover stays above.
        cardBackdrop.frame = container.bounds
        cardBackdrop.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        cardBackdrop.isUserInteractionEnabled = false
        cardBackdrop.accessibilityElementsHidden = true
        container.insertSubview(cardBackdrop, belowSubview: cardLayer)
        // Layout can disable animations, which would apply the full material immediately.
        DispatchQueue.main.async { [weak self] in self?.refreshCardBackdrop() }
    }

    @objc private func refreshCardBackdrop(_ notification: Notification? = nil) {
        guard cardBackdrop.superview != nil, card?.navigationController?.isBeingDismissed == false else { return }
        if UIAccessibility.isReduceTransparencyEnabled {
            clearCardBlur()
            return
        }
        // Suspension can finish the paused animation and leave the full material
        // covering the page. Rebuild only that effect, without moving the WebView.
        guard cardBlur?.state != .active else { return }
        cardBackdrop.effect = nil
        // UIKit already dims the page. Scrub just the start of the blur, keeping
        // the effect view opaque and the animator paused for the life of the card.
        let blur = UIViewPropertyAnimator(duration: 1, curve: .linear) { [cardBackdrop] in
            cardBackdrop.effect = UIBlurEffect(style: .systemUltraThinMaterial)
        }
        blur.fractionComplete = 0.10
        cardBlur = blur
    }

    private func clearCardBlur() {
        if cardBlur?.state == .active { cardBlur?.stopAnimation(true) }
        cardBlur = nil
        cardBackdrop.effect = nil
    }

    /// The page's area, and the fold across it.
    private var posture: [CGRect] {
        guard #available(iOS 27.1, *), let view = controller.viewIfLoaded else { return [controller.contentArea] }
        return [controller.contentArea] + view.reservedRegions(kind: .division).filter(\.isActive).map(\.frame)
    }

    /// The fold of a device that stands half open on its lower half.
    private var laptopFold: CGRect? { posture.dropFirst().first { $0.width > $0.height } }

    /// Half folded like a book, a card opens on the side that was pressed.
    @available(iOS 27.0, *)
    private var cardPlacement: UISheetPresentationController.Placement {
        if laptopFold != nil { return .automatic }
        guard let fold = posture.dropFirst().first(where: { $0.height > $0.width }) else { return .center }
        // Pressed on the outer screen, the card opens beside the bars once unfolded.
        guard let cardX, cardScreen == controller.view.bounds.size else {
            if #available(iOS 27.1, *), controller.traitCollection.verticalBarEdge == .leading { return .leading }
            return .trailing
        }
        let leftToRight = controller.view.effectiveUserInterfaceLayoutDirection == .leftToRight
        return (cardX < fold.midX) == leftToRight ? .leading : .trailing
    }

    /// No placement avoids a fold across the device. UIKit centers the preferred
    /// size and rests the card at its bottom, so ask for the whole height there
    /// and let the detent end below the fold.
    @available(iOS 27.0, *)
    private func place(_ navigation: UINavigationController) {
        navigation.sheetPresentationController?.preferredPlacement = cardPlacement
        navigation.preferredContentSize = CGSize(
            width: 560, height: laptopFold == nil ? cardHeight : UIView.layoutFittingExpandedSize.height)
        navigation.sheetPresentationController?.invalidateDetents()
    }

    private var cardHeight: CGFloat {
        cardBodyHeight + (card?.navigationController?.navigationBar.frame.maxY ?? 0)
    }

    @available(iOS 27.0, *)
    private func update(_ card: SheetCardController, with wanted: TabNavigationSnapshot.Card, animated: Bool) {
        guard let navigation = card.navigationController else { return }
        cardBodyHeight = wanted.height
        navigation.overrideUserInterfaceStyle = controller.overrideUserInterfaceStyle
        navigation.view.backgroundColor = UIColor(rgb: wanted.color)
        card.view.backgroundColor = UIColor(rgb: wanted.color)
        card.navigationItem.title = wanted.title
        let dismiss: TabNavigationSnapshot.PageAction.Item.Kind = wanted.back == true ? .back : .close
        let kind = wanted.cancel == nil ? dismiss.rawValue : "cancel"
        // A new button fades in its own glass, so the same buttons change in place.
        if card.dismissKind != kind || (card.submitButton == nil) != (wanted.submit == nil) {
            card.dismissKind = kind
            card.dismissButton = cardButton(kind: wanted.cancel == nil ? "close" : "cancel", symbol: dismiss.symbol)
            card.submitButton = wanted.submit.map { _ in
                let button = cardButton(kind: "submit", symbol: "checkmark")
                button.style = .prominent
                return button
            }
            card.placeButtons(animated: animated)
        }
        card.dismissButton.map { Self.show(wanted.cancel ?? wanted.close, on: $0) }
        if let submit = wanted.submit, let button = card.submitButton {
            Self.show(submit, on: button)
            button.tintColor = submit.danger ? .systemRed : nil
        }
        guard laptopFold != nil || navigation.preferredContentSize.height != cardHeight else { return }
        if animated {
            navigation.sheetPresentationController?.animateChanges { place(navigation) }
        } else {
            place(navigation)
        }
    }

    private func cardButton(kind: String, symbol: String) -> UIBarButtonItem {
        UIBarButtonItem(image: UIImage(systemName: symbol),
                        primaryAction: UIAction { [weak self] _ in self?.callCard("perform", ["kind": kind]) })
    }

    private static func show(_ button: TabNavigationSnapshot.Card.Button, on item: UIBarButtonItem) {
        item.title = button.label
        item.accessibilityLabel = button.label
        item.isEnabled = !button.disabled
    }

    @available(iOS 27.0, *)
    private func moveWebview(into card: SheetCardController) {
        guard let webview, let pageView = webview.superview else { return }
        if let picture = webview.snapshotView(afterScreenUpdates: pageSnapshot != nil) {
            // The page's area can change below the picture, which keeps its own shape.
            let cover = UIView(frame: webview.frame)
            // The page is already interactive while its last picture is leaving.
            cover.isUserInteractionEnabled = false
            cover.backgroundColor = webview.underPageBackgroundColor
            picture.autoresizingMask = [.flexibleTopMargin, .flexibleBottomMargin, .flexibleLeftMargin, .flexibleRightMargin]
            cover.addSubview(picture)
            pageView.addSubview(cover)
            if let pageSnapshot {
                pageView.bringSubviewToFront(pageSnapshot)
                Self.fadeOut(pageSnapshot)
            }
            pageSnapshot = cover
        }
        webview.alpha = 0
        card.slot.addSubview(webview)
        card.slot.didLayout = { [weak self, weak card] in
            guard let self, let card else { return }
            self.layoutCard(card)
        }
        layoutCard(card)
    }

    private func pageNeedsRefresh(keyboard: Bool) -> Bool {
        posture != pagePosture || (pageHasKeyboard && !keyboard)
    }

    @available(iOS 27.0, *)
    private func layoutCard(_ card: SheetCardController) {
        guard let webview, webview.superview === card.slot else { return }
        placeCardBackdrop(for: card)
        let page = controller.contentArea.size
        card.pageWidth.constant = page.width
        let frame = CGRect(origin: .zero, size: page)
        if webview.frame != frame { webview.frame = frame }
        let keyboard = card.hasKeyboard
        if pageNeedsRefresh(keyboard: keyboard) {
            NSObject.cancelPreviousPerformRequests(withTarget: self, selector: #selector(retakePage), object: nil)
            perform(#selector(retakePage), with: nil, afterDelay: posture != pagePosture ? 0.05 : 0.3)
        }
        if let navigation = card.navigationController, let sheet = navigation.sheetPresentationController,
           sheet.preferredPlacement != cardPlacement {
            sheet.animateChanges { place(navigation) }
        }
        let area = card.slot.bounds.size
        guard area.width > 0, area.height > 0 else { return }
        callCard("layout", ["width": min(area.width, page.width), "height": area.height,
                            "bottom": keyboard ? 0 : card.view.safeAreaInsets.bottom]) { [weak self, weak card, weak webview] in
            // The page may have borrowed the web view since.
            guard let self, let card, self.card === card, let webview, webview.superview === card.slot else { return }
            webview.alpha = 1
            card.revealBody()
        }
    }

    private static func fadeOut(_ picture: UIView) {
        UIView.animate(withDuration: 0.25) { picture.alpha = 0 } completion: { _ in picture.removeFromSuperview() }
    }

    /// Lends the web view back for the moment the page needs to lay out for the
    /// new posture behind its old picture, then takes the next one.
    @available(iOS 27.0, *)
    @objc private func retakePage() {
        // A new card may already have taken its own picture during the delay.
        guard let card, wantedCard != nil, pageNeedsRefresh(keyboard: card.hasKeyboard),
              let webview, let pageView = selectedPageView else { return }
        guard !cardMoving else {
            perform(#selector(retakePage), with: nil, afterDelay: 0.3)
            return
        }
        // Unfolding can leave the content area empty until the next layout pass.
        guard !controller.contentArea.isEmpty else {
            controller.view.setNeedsLayout()
            perform(#selector(retakePage), with: nil, afterDelay: 0.05)
            return
        }
        cardMoving = true
        pagePosture = posture
        pageHasKeyboard = card.hasKeyboard
        // The tab bar can briefly reserve a different edge on resume. Resize
        // the picture only for a change that survived the layout passes.
        if let pageSnapshot {
            pageSnapshot.frame = controller.view.convert(controller.contentArea, to: pageSnapshot.superview)
        }
        // Only now do the fold and the sheet's container agree.
        if let navigation = card.navigationController {
            navigation.sheetPresentationController?.animateChanges { place(navigation) }
        }
        card.coverBody()
        mount(webview, in: pageView)
        syncPageAction()
        if let pageSnapshot { pageView.bringSubviewToFront(pageSnapshot) }
        webview.subviews.lazy.compactMap { $0 as? ViewportObserver }.first?.refresh()
        // The observer tells the page about the posture first.
        DispatchQueue.main.async { [weak self, card] in
            self?.callCard("settle", [:]) { [weak self, weak card] in
                guard let self, let card, self.card === card else { return }
                if self.wantedCard != nil { self.moveWebview(into: card) }
                self.cardMoving = false
                self.syncCard()
            }
        }
    }

    @available(iOS 27.0, *)
    private func dismissCard() {
        guard let card, let webview, let pageView = selectedPageView else { return }
        cardMoving = true
        card.slot.didLayout = nil
        card.coverBody()
        mount(webview, in: pageView)
        syncPageAction()
        if let pageSnapshot { pageView.bringSubviewToFront(pageSnapshot) }
        let picture = pageSnapshot
        pageSnapshot = nil
        callCard("settle", [:]) { picture?.removeFromSuperview() }
        controller.dismiss(animated: true) { [weak self] in
            guard let self, self.card === card else { return }
            self.cardBackdrop.removeFromSuperview()
            self.clearCardBlur()
            self.card = nil
            self.cardMoving = false
            self.syncCard()
        }
        card.transitionCoordinator?.animate(alongsideTransition: { [weak self, weak card] context in
            guard let self, let card, self.card === card, let blur = self.cardBlur,
                  blur.state == .active, blur.fractionComplete > 0 else { return }
            // Stopping the paused blur would show the full material first. Run it back instead.
            blur.isReversed = true
            blur.continueAnimation(withTimingParameters: nil,
                                   durationFactor: context.transitionDuration / (blur.fractionComplete * blur.duration))
        })
    }

    /// The bar's empty space is outside the document, which still has to close its panel.
    @objc private func pressOutside() {
        webview?.callAsyncJavaScript(
            "if (window.__polarisIosViewport?.documentId === documentId) window.dispatchEvent(new Event('polaris:ios-outside-press'));",
            arguments: ["documentId": documentId], in: nil, in: .page, completionHandler: { _ in }
        )
    }

    func gestureRecognizer(_ recognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        sequence(first: touch.view, next: { $0?.superview }).allSatisfy { !($0 is UIControl) && $0 !== webview }
    }

    func presentationControllerDidAttemptToDismiss(_ presentationController: UIPresentationController) {
        callCard("perform", ["kind": "close"])
    }

    private func callCard(_ method: String, _ value: [String: Any], completion: (() -> Void)? = nil) {
        webview?.callAsyncJavaScript(
            "if (window.__polarisIosViewport?.documentId === documentId) await window.__polarisIosCard?.[method](value);",
            arguments: ["documentId": documentId, "method": method, "value": value], in: nil, in: .page,
            completionHandler: { _ in completion?() }
        )
    }

    private func refreshTransitionCanvas() {
        guard managed, hasRoot, let webview else { return }
        paintTransitionCanvas(webview)
        controller.repaintBackdrop()
        if let card, wantedCard != nil, let pageSnapshot, pageSnapshot.backgroundColor != webview.underPageBackgroundColor {
            pagePosture.removeAll()
            card.slot.setNeedsLayout()
        }
    }

    private func paintTransitionCanvas(_ webview: WKWebView) {
        let color = controller.canvasColor(for: webview)
        // The same opaque canvas covers each surface UIKit or WebKit can
        // expose between layout passes. Do not put the sheet's dim on these
        // layers: the WebView already draws its own scrim over this base.
        let surfaces: [UIView?] = [window, rootView, webview, webview.scrollView]
        UIView.performWithoutAnimation {
            for surface in surfaces {
                if let surface, surface.backgroundColor != color { surface.backgroundColor = color }
            }
            if webview.underPageBackgroundColor != color { webview.underPageBackgroundColor = color }
        }
    }

    private var hasRoot: Bool {
        guard let root, let rootView, let window else { return false }
        return window.windowScene != nil && window.rootViewController === root &&
            root.viewIfLoaded === rootView && rootView.window === window &&
            controller.parent === root && controller.viewIfLoaded?.superview === rootView
    }

    func hosts(_ view: WKWebView) -> Bool {
        managed && webview === view && hasRoot && view.window === window &&
            (view.isDescendant(of: controller.view) || card.map { view.isDescendant(of: $0.slot) } == true)
    }

    func uses(_ view: WKWebView) -> Bool { webview === view }

    private func discardCard() {
        wantedCard = nil
        guard card != nil else { return }
        card = nil
        cardMoving = false
        pageSnapshot?.removeFromSuperview()
        pageSnapshot = nil
        cardBackdrop.removeFromSuperview()
        clearCardBlur()
        controller.dismiss(animated: false)
    }

    func detach(notify: Bool = false) {
        let shouldNotify = notify && managed
        managed = false
        removePageAction()
        backgroundObservation = nil
        NotificationCenter.default.removeObserver(self, name: UIScene.willEnterForegroundNotification, object: nil)
        NotificationCenter.default.removeObserver(self, name: UIScene.didActivateNotification, object: nil)
        if let reduceTransparencyObservation {
            NotificationCenter.default.removeObserver(reduceTransparencyObservation)
            self.reduceTransparencyObservation = nil
        }
        controller.delegate = nil
        // UIKit can remove the previously selected page before the new page
        // enters the window. Ownership survives that temporary disconnection.
        if let webview, let mountedPageView,
           webview.superview === mountedPageView || webview.superview is SheetCardSlot,
           let rootView, let root, window?.rootViewController === root, root.viewIfLoaded === rootView {
            webview.translatesAutoresizingMaskIntoConstraints = originalUsesAutoresizingMask
            webview.autoresizingMask = originalAutoresizingMask
            webview.frame = rootView.bounds
            webview.alpha = 1
            rootView.insertSubview(webview, at: min(originalSubviewIndex, rootView.subviews.count))
        }
        mountedPageView = nil
        if card != nil { callCard("settle", [:]) }
        discardCard()
        controller.willMove(toParent: nil)
        NSLayoutConstraint.deactivate(rootConstraints)
        rootConstraints.removeAll()
        controller.viewIfLoaded?.removeFromSuperview()
        controller.removeFromParent()
        if shouldNotify, let webview {
            webview.callAsyncJavaScript(
                "if (window.__polarisIosViewport?.documentId === documentId) window.dispatchEvent(new Event('polaris:ios-tab-navigation-unavailable'));",
                arguments: ["documentId": documentId], in: nil, in: .page, completionHandler: { _ in }
            )
        }
    }

    func tabBarController(_ tabBarController: UITabBarController, shouldSelectTab tab: UITab) -> Bool {
        guard tabBarController === controller else { return false }
        if tab.identifier == Self.bottomActionIdentifier {
            if #available(iOS 27.1, *), let command = bottomPageCommand, !command.disabled, let id = pageActionID,
               tab.isEnabled, !controller.isTabBarHidden, let webview, hosts(webview) {
                callPageAction("perform", id: id, kind: command.kind, source: tab.frame(in: webview))
            }
            // The independent control sends a command, never changes the destination.
            return false
        }
        if applyingSnapshot { return true }
        guard let webview, hosts(webview), !controller.isTabBarHidden else { return false }
        // UIKit moves the selection at once, with its own animation. The web
        // view follows into the new page, and the document renders it there.
        let previous = tabBarController.selectedTab
        if tab !== previous { tappedTab = tab.identifier }
        webview.callAsyncJavaScript(
            "return window.__polarisIosViewport?.documentId === documentId && !window.dispatchEvent(new CustomEvent('polaris:ios-tab-navigation-intent', { cancelable: true, detail: { id } }));",
            arguments: ["id": tab.identifier, "documentId": documentId], in: nil, in: .page
        ) { [weak self] result in
            guard (try? result.get() as? Bool) != true, let self, self.controller.selectedTab === tab else { return }
            self.controller.selectedTab = previous
            self.followSelectedTab()
        }
        return tab !== previous
    }

    func tabBarController(_ tabBarController: UITabBarController, didSelectTab selectedTab: UITab, previousTab: UITab?) {
        // Rearranging the tabs also reports a selection. Only a tap moves the page.
        guard tappedTab == selectedTab.identifier else { return }
        tappedTab = nil
        followSelectedTab()
    }

    private func followSelectedTab() {
        guard #available(iOS 27.0, *), let webview else { return }
        carryPageAction()
        // The new page joins the window, and the content guide's tree, here.
        controller.view.layoutIfNeeded()
        if let pageView = selectedPageView, pageView.window != nil { mount(webview, in: pageView) }
    }

    @available(iOS 27.0, *)
    private func syncPageAction() {
        guard let navigation = controller.selectedTab?.viewController as? UINavigationController,
              let page = navigation.topViewController else { return }
        placePageAction(wantedPageAction, for: page, in: navigation)
    }

    @available(iOS 27.0, *)
    private func placePageAction(_ action: TabNavigationSnapshot.PageAction?, for page: UIViewController,
                                 in navigation: UINavigationController) {
        guard let action, let webview else {
            removePageAction()
            return
        }
        if action.placement == .bottomCompanion {
            guard #available(iOS 27.1, *), !controller.isTabBarHidden,
                  let command = action.items.first,
                  Self.hasBottomCompanionPosition(for: webview, settingsBack: command.kind == .back) else {
                removePageAction()
                callPageAction("clear", id: action.id)
                return
            }
            placeBottomCompanion(action, command: command)
            return
        }
        guard Self.hasPageActionPosition(for: webview, overlayDismiss: action.placement == .overlayDismiss, rtl: action.rtl) else {
            removePageAction()
            callPageAction("clear", id: action.id)
            return
        }
        if pageActionID == action.id, pageActionNavigation === navigation, pageBarItems.count == action.items.count {
            for (item, command) in zip(pageBarItems, action.items) {
                item.title = command.label
                item.accessibilityLabel = command.label
                item.accessibilityValue = command.value
                item.isEnabled = !command.disabled
            }
            return
        }
        // A bar that already shows buttons changes them in place.
        let replaces = pageActionNavigation === navigation && !navigation.isNavigationBarHidden
        if !replaces { removePageAction() }

        // UIKit lays out the actions in the pane's horizontal or vertical bar.
        let items = action.items.map { command in
            let item = UIBarButtonItem(title: command.label, image: UIImage(systemName: command.kind.symbol), primaryAction: UIAction { [weak self] _ in
                guard let self, self.pageActionID == action.id, let webview = self.webview, self.hosts(webview) else { return }
                let button = self.pageBarItems.first { $0.title == command.label }
                self.cardSource = button
                self.callPageAction("perform", id: action.id, kind: command.kind, source: button?.frame(in: webview))
            })
            item.accessibilityLabel = command.label
            item.accessibilityValue = command.value
            item.isEnabled = !command.disabled
            if action.items.count > 1 { item.visibilityPriority = .high }
            if #available(iOS 27.1, *) {
                item.axisBehavior = .verticalPreferred
            }
            return item
        }
        let navigationItem = page.navigationItem
        navigationItem.hidesBackButton = true
        navigationItem.leftItemsSupplementBackButton = false
        let hasLeading = action.items.first.map { [.back, .close, .collapse].contains($0.kind) } ?? false
        navigationItem.setLeftBarButton(hasLeading ? items.first : nil, animated: replaces)
        navigationItem.setRightBarButtonItems((hasLeading ? items.dropFirst() : items[...]).reversed(), animated: replaces)
        navigation.navigationBar.semanticContentAttribute = action.rtl ? .forceRightToLeft : .forceLeftToRight
        pageBarItems = items
        pageActionNavigation = navigation
        pageActionID = action.id
        callPageAction("present", id: action.id) { [weak self, weak navigation] accepted in
            guard let self, let navigation, self.pageActionNavigation === navigation,
                  self.pageActionID == action.id else { return }
            // The device can change presentation while WebKit returns its ACK.
            if accepted, let webview = self.webview, self.hosts(webview), Self.hasPageActionPosition(for: webview, overlayDismiss: action.placement == .overlayDismiss, rtl: action.rtl) {
                navigation.setNavigationBarHidden(false, animated: true)
            } else {
                self.removePageAction()
            }
        }
    }

    @available(iOS 27.1, *)
    private func placeBottomCompanion(_ action: TabNavigationSnapshot.PageAction,
                                      command: TabNavigationSnapshot.PageAction.Item) {
        if pageActionID == action.id { return }
        removePageAction()
        let tab = UITab(title: command.label, image: UIImage(systemName: command.kind.symbol),
                        identifier: Self.bottomActionIdentifier) { _ in UIViewController() }
        // The page ignores a press until it has accepted this action below.
        tab.isEnabled = !command.disabled
        pageActionID = action.id
        bottomPageCommand = command
        replaceBottomCompanion(with: tab)
        controller.view.layoutIfNeeded()
        guard tab.hasVisiblePlacement else { removePageAction(); return }
        callPageAction("present", id: action.id) { [weak self, weak tab] accepted in
            guard let self, let tab, self.pageActionID == action.id else { return }
            // Do not hide the Web fallback unless UIKit still owns a visible slot.
            guard accepted, let webview = self.webview, self.hosts(webview), !self.controller.isTabBarHidden,
                  Self.hasBottomCompanionPosition(for: webview, settingsBack: command.kind == .back), tab.hasVisiblePlacement else {
                self.removePageAction()
                return
            }
        }
    }

    @available(iOS 27.1, *)
    private func replaceBottomCompanion(with tab: UITab?) {
        let selected = controller.selectedTab
        var destinations = controller.tabs.filter { $0.identifier != Self.bottomActionIdentifier }
        if let tab { destinations.append(tab) }
        if tab == nil { controller.setProminentTabIdentifier(nil, animated: false) }
        controller.setTabs(destinations, animated: false)
        if let tab { controller.setProminentTabIdentifier(tab.identifier, animated: false) }
        if let selected, selected.identifier != Self.bottomActionIdentifier, controller.selectedTab !== selected {
            controller.selectedTab = selected
        }
    }

    @available(iOS 27.1, *)
    private static func hasBottomCompanionPosition(for webview: WKWebView, settingsBack: Bool) -> Bool {
        guard let window = webview.window else { return false }
        let traits = webview.traitCollection
        let edge = traits.verticalBarEdge
        let bounds = webview.bounds
        let insets = webview.safeAreaInsets
        guard traits.userInterfaceIdiom == .phone, edge != .leading, edge != .trailing,
              window.bounds.width <= window.bounds.height, bounds.width - insets.left - insets.right >= (settingsBack ? 296 : 600) else {
            return false
        }
        let start = bounds.minX + insets.left
        let end = bounds.maxX - insets.right
        let top = bounds.minY + insets.top
        let bottom = bounds.maxY - insets.bottom
        let tap: CGFloat = 48
        guard bottom - top >= tap else { return false }
        let bottomBand = CGRect(x: start, y: bottom - tap, width: end - start, height: tap)
        guard !webview.reservedRegions(kind: .occlusion).contains(where: {
            $0.isActive && $0.frame.intersects(bottomBand)
        }) else { return false }
        let divisions = webview.reservedRegions(kind: .division).compactMap { region -> CGRect? in
            guard region.isActive else { return nil }
            let frame = region.frame.intersection(bounds)
            return frame.isNull || frame.isInfinite ? nil : frame
        }
        if settingsBack { return !divisions.contains(where: { $0.intersects(bottomBand) }) }
        if divisions.isEmpty {
            // The shared safe-width guard above already excludes the compact outer phone.
            return traits.verticalSizeClass == .regular &&
                (traits.horizontalSizeClass == .regular || traits.horizontalSizeClass == .compact)
        }
        guard divisions.count == 1, let hinge = divisions.first else { return false }
        return hinge.width > hinge.height && hinge.minX <= start &&
            hinge.maxX >= end && hinge.minY > top &&
            bottom - hinge.maxY >= 3 * tap + 8
    }

    private static func hasPageActionPosition(for webview: WKWebView, overlayDismiss: Bool, rtl: Bool) -> Bool {
        guard let window = webview.window else { return false }
        if overlayDismiss {
            let safe = webview.bounds.inset(by: webview.safeAreaInsets)
            let tap: CGFloat = 48
            guard safe.width >= 2 * tap, safe.height >= tap else { return false }
            let leading = CGRect(x: rtl ? safe.maxX - tap : safe.minX, y: safe.minY, width: tap, height: tap)
            if #available(iOS 27.1, *) {
                return !webview.reservedRegions(kind: .occlusion).contains(where: { $0.isActive && $0.frame.intersects(leading) }) &&
                    !webview.reservedRegions(kind: .division).contains(where: { $0.isActive && $0.frame.intersects(leading) })
            }
            return false
        }
        if #available(iOS 27.1, *) {
            let edge = webview.traitCollection.verticalBarEdge
            if edge == .leading || edge == .trailing { return true }
        }
        return window.bounds.width > window.bounds.height
    }

    /// The next page starts with this page's buttons. Its own then replace them in
    /// place, so UIKit turns one into the other instead of leaving a gap.
    @available(iOS 27.0, *)
    private func carryPageAction() {
        guard let previous = pageActionNavigation, !previous.isNavigationBarHidden,
              let next = controller.selectedTab?.viewController as? UINavigationController, next !== previous,
              let from = previous.topViewController?.navigationItem, let to = next.topViewController?.navigationItem else {
            removePageAction()
            return
        }
        let leading = from.leftBarButtonItem, trailing = from.rightBarButtonItems
        from.leftBarButtonItem = nil
        from.rightBarButtonItems = nil
        previous.setNavigationBarHidden(true, animated: false)
        to.hidesBackButton = true
        to.leftBarButtonItem = leading
        to.rightBarButtonItems = trailing
        next.navigationBar.semanticContentAttribute = previous.navigationBar.semanticContentAttribute
        next.setNavigationBarHidden(false, animated: false)
        pageActionNavigation = next
    }

    private func removePageAction() {
        if #available(iOS 27.1, *), bottomPageCommand != nil {
            bottomPageCommand = nil
            replaceBottomCompanion(with: nil)
        }
        pageActionNavigation?.setNavigationBarHidden(true, animated: true)
        if let item = pageActionNavigation?.topViewController?.navigationItem {
            item.setLeftBarButton(nil, animated: true)
            item.setRightBarButtonItems(nil, animated: true)
        }
        pageBarItems.removeAll()
        pageActionNavigation = nil
        if let id = pageActionID {
            pageActionID = nil
            callPageAction("clear", id: id)
        }
    }

    private func callPageAction(_ method: String, id: String, kind: TabNavigationSnapshot.PageAction.Item.Kind? = nil,
                                source: CGRect? = nil, completion: ((Bool) -> Void)? = nil) {
        guard let webview else { return }
        let frame = source.flatMap { rect -> [String: CGFloat]? in
            guard !rect.isEmpty, !rect.isInfinite else { return nil }
            return ["x": rect.minX - webview.bounds.minX, "y": rect.minY - webview.bounds.minY,
                    "width": rect.width, "height": rect.height]
        }
        webview.callAsyncJavaScript(
            "return window.__polarisIosViewport?.documentId === documentId && window.__polarisIosPageAction?.[method](id, kind, frame ?? undefined) === true;",
            arguments: ["documentId": documentId, "id": id, "method": method, "kind": kind?.rawValue ?? "", "frame": frame ?? NSNull()], in: nil, in: .page,
            completionHandler: { result in completion?((try? result.get()) as? Bool == true) }
        )
    }

    private static func pin(_ view: UIView, to parent: UIView) -> [NSLayoutConstraint] {
        [view.topAnchor.constraint(equalTo: parent.topAnchor),
         view.bottomAnchor.constraint(equalTo: parent.bottomAnchor),
         view.leadingAnchor.constraint(equalTo: parent.leadingAnchor),
         view.trailingAnchor.constraint(equalTo: parent.trailingAnchor)]
    }
}
