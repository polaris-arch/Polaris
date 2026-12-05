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
                case back, close, add, more, catalog, url, collapse, previous, next

                var symbol: String {
                    switch self {
                    case .back: return "chevron.backward"
                    case .close: return "xmark"
                    case .add: return "plus"
                    case .more: return "ellipsis"
                    case .catalog: return "books.vertical"
                    case .url: return "link"
                    case .collapse: return "chevron.up"
                    case .previous: return "chevron.backward"
                    case .next: return "chevron.forward"
                    }
                }
            }

            let kind: Kind
            let label: String
            let disabled: Bool
            let value: String?
        }

        let id: String
        let rtl: Bool
        let items: [Item]

        func accepts(on selected: String) -> Bool {
            guard !id.isEmpty, items.allSatisfy({ !$0.label.isEmpty }) else { return false }
            switch items.map(\.kind) {
            case [.back], [.close]: return true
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
    let documentId: String
    let uiTheme: Theme
    let pageAction: PageAction?
    let sheetBackdrop: SheetBackdrop?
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
        repaintBackdrop()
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
        let background = sheet.map { Self.color($0.dimmed) } ?? canvasColor(for: webview)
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
            footerLayer.backgroundColor = Self.color(footer.color).cgColor
        }
    }

    private static func color(_ rgb: UInt32) -> UIColor {
        UIColor(red: CGFloat((rgb >> 16) & 255) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                blue: CGFloat(rgb & 255) / 255, alpha: 1)
    }
}

@MainActor
final class SystemTabNavigation: NSObject, UITabBarControllerDelegate {
    private static let symbols = [
        "home": "house",
        "nodes": "server.rack",
        "rules": "arrow.triangle.branch",
        "connections": "waveform.path.ecg",
        "settings": "gearshape",
    ]

    private static let connectedHomeImage: UIImage? = {
        guard let house = UIImage(systemName: "house")?.withTintColor(.black, renderingMode: .alwaysOriginal),
              let check = UIImage(systemName: "checkmark", withConfiguration: UIImage.SymbolConfiguration(pointSize: 10, weight: .bold))?
                .withTintColor(.black, renderingMode: .alwaysOriginal) else { return nil }
        let canvas = CGSize(width: 28, height: 24)
        let height = 20 * house.size.height / house.size.width
        return UIGraphicsImageRenderer(size: canvas).image { _ in
            house.draw(in: CGRect(x: 2, y: (canvas.height - height) / 2, width: 20, height: height))
            check.draw(at: CGPoint(x: canvas.width - check.size.width, y: 1))
        }.withRenderingMode(.alwaysTemplate)
    }()
    private var homeConnected = false

    private let controller = SheetBackdropTabBarController()
    let documentId: String
    private weak var webview: WKWebView?
    private weak var window: UIWindow?
    private weak var root: UIViewController?
    private weak var rootView: UIView?
    private weak var mountedPageView: UIView?
    private let originalSubviewIndex: Int
    private let originalUsesAutoresizingMask: Bool
    private var contentConstraints: [NSLayoutConstraint] = []
    private var rootConstraints: [NSLayoutConstraint] = []
    private var backgroundObservation: NSKeyValueObservation?
    private var managed = false
    private var applyingSnapshot = false
    private weak var pageActionNavigation: UINavigationController?
    private var pageActionID: String?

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

    @available(iOS 26.0, *)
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
        super.init()

        // Tao still owns the window's root view controller. UIKit owns the tab
        // bar, and each selected native tab hosts the same existing web view.
        controller.tabs = snapshot.items.map { item in
            let image = Self.symbols[item.id].flatMap { UIImage(systemName: $0) }
            return UITab(title: item.title, image: image, identifier: item.id) { _ in
                let navigation = UINavigationController(rootViewController: UIViewController())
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
    }

    @available(iOS 26.0, *)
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
            if tab.title != item.title { tab.title = item.title }
            if item.id == "home" {
                let connected = item.indicator == .connected
                if homeConnected != connected {
                    tab.image = (connected ? Self.connectedHomeImage : nil) ?? UIImage(systemName: "house")
                    homeConnected = connected
                }
                let badge = item.indicator == .error ? "!" : nil
                if tab.badgeValue != badge { tab.badgeValue = badge }
            }
            return tab
        }
        if controller.tabs.map(\.identifier) != orderedTabs.map(\.identifier) {
            controller.setTabs(orderedTabs, animated: false)
        }
        if controller.isTabBarHidden == snapshot.visible {
            controller.setTabBarHidden(!snapshot.visible, animated: false)
        }
        controller.tabBar.isUserInteractionEnabled = snapshot.visible
        controller.tabBar.accessibilityElementsHidden = !snapshot.visible

        if controller.selectedTab !== selected {
            removePageAction()
            controller.selectedTab = selected
        }
        rootView.layoutIfNeeded()
        let guide = controller.contentLayoutGuide
        guard controller.selectedTab === selected, selected.tabBarController === controller,
              let navigation = selected.viewController as? UINavigationController,
              let page = navigation.topViewController, let pageView = page.viewIfLoaded, pageView.window === window,
              let guideView = guide.owningView,
              let tabView = controller.viewIfLoaded,
              guideView === tabView || guideView.isDescendant(of: tabView) else { return false }
        if webview.superview !== pageView {
            NSLayoutConstraint.deactivate(contentConstraints)
            webview.translatesAutoresizingMaskIntoConstraints = false
            pageView.addSubview(webview)
            mountedPageView = pageView
            contentConstraints = Self.pin(webview, to: guide)
            NSLayoutConstraint.activate(contentConstraints)
        }
        rootView.layoutIfNeeded()
        managed = webview.window === window && webview.superview === pageView &&
            controller.isTabBarHidden == !snapshot.visible && !guide.layoutFrame.isEmpty
        controller.repaintBackdrop()
        placePageAction(managed ? snapshot.pageAction : nil, for: page, in: navigation)
        return managed
    }

    private func refreshTransitionCanvas() {
        guard managed, hasRoot, let webview else { return }
        paintTransitionCanvas(webview)
        controller.repaintBackdrop()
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
        managed && webview === view && hasRoot && view.window === window && view.isDescendant(of: controller.view)
    }

    func uses(_ view: WKWebView) -> Bool { webview === view }

    func detach(notify: Bool = false) {
        let shouldNotify = notify && managed
        managed = false
        removePageAction()
        backgroundObservation = nil
        controller.delegate = nil
        NSLayoutConstraint.deactivate(contentConstraints)
        contentConstraints.removeAll()
        // UIKit can remove the previously selected page before the new page
        // enters the window. Ownership survives that temporary disconnection.
        if let webview, let mountedPageView, webview.superview === mountedPageView,
           let rootView, let root, window?.rootViewController === root, root.viewIfLoaded === rootView {
            webview.translatesAutoresizingMaskIntoConstraints = originalUsesAutoresizingMask
            webview.frame = rootView.bounds
            rootView.insertSubview(webview, at: min(originalSubviewIndex, rootView.subviews.count))
        }
        mountedPageView = nil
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

    @available(iOS 18.0, *)
    func tabBarController(_ tabBarController: UITabBarController, shouldSelectTab tab: UITab) -> Bool {
        guard tabBarController === controller else { return false }
        if applyingSnapshot { return true }
        guard let webview, hosts(webview), !controller.isTabBarHidden else { return false }
        // A tap is an intent even on the selected item. Only the next web
        // snapshot may move the native selection and the associated content.
        webview.callAsyncJavaScript(
            "if (window.__polarisIosViewport?.documentId === documentId) window.dispatchEvent(new CustomEvent('polaris:ios-tab-navigation-intent', { detail: { id } }));",
            arguments: ["id": tab.identifier, "documentId": documentId], in: nil, in: .page, completionHandler: { _ in }
        )
        return false
    }

    private func placePageAction(_ action: TabNavigationSnapshot.PageAction?, for page: UIViewController,
                                 in navigation: UINavigationController) {
        guard let action, let webview, Self.hasPageActionPosition(for: webview) else {
            removePageAction()
            return
        }
        if pageActionID == action.id, pageActionNavigation === navigation { return }
        removePageAction()

        // UIKit lays out the actions in the pane's horizontal or vertical bar.
        let items = action.items.map { command in
            let item = UIBarButtonItem(title: command.label, image: UIImage(systemName: command.kind.symbol), primaryAction: UIAction { [weak self] _ in
                guard let self, self.pageActionID == action.id, let webview = self.webview, self.hosts(webview) else { return }
                self.callPageAction("perform", id: action.id, kind: command.kind)
            })
            item.accessibilityLabel = command.label
            item.accessibilityValue = command.value
            item.isEnabled = !command.disabled
            if #available(iOS 27.1, *) {
                item.axisBehavior = .verticalPreferred
                if action.items.count > 1 { item.visibilityPriority = .high }
            }
            return item
        }
        let navigationItem = page.navigationItem
        navigationItem.hidesBackButton = true
        navigationItem.leftItemsSupplementBackButton = false
        let hasLeading = action.items.first.map { [.back, .close, .collapse].contains($0.kind) } ?? false
        if hasLeading { navigationItem.leftBarButtonItem = items.first }
        let trailing = hasLeading ? items.dropFirst() : items[...]
        if !trailing.isEmpty {
            navigationItem.trailingItemGroups = [UIBarButtonItemGroup(barButtonItems: Array(trailing), representativeItem: nil)]
        }
        navigation.navigationBar.semanticContentAttribute = action.rtl ? .forceRightToLeft : .forceLeftToRight
        pageActionNavigation = navigation
        pageActionID = action.id
        callPageAction("present", id: action.id) { [weak self, weak navigation] accepted in
            guard let self, let navigation, self.pageActionNavigation === navigation,
                  self.pageActionID == action.id else { return }
            // The device can change presentation while WebKit returns its ACK.
            if accepted, let webview = self.webview, self.hosts(webview), Self.hasPageActionPosition(for: webview) {
                navigation.setNavigationBarHidden(false, animated: false)
            } else {
                self.removePageAction()
            }
        }
    }

    private static func hasPageActionPosition(for webview: WKWebView) -> Bool {
        guard let window = webview.window else { return false }
        if #available(iOS 27.1, *) {
            let edge = webview.traitCollection.verticalBarEdge
            if edge == .leading || edge == .trailing { return true }
        }
        return window.bounds.width > window.bounds.height
    }

    private func removePageAction() {
        pageActionNavigation?.setNavigationBarHidden(true, animated: false)
        if let item = pageActionNavigation?.topViewController?.navigationItem {
            item.leftBarButtonItem = nil
            item.trailingItemGroups = []
        }
        pageActionNavigation = nil
        if let id = pageActionID {
            pageActionID = nil
            callPageAction("clear", id: id)
        }
    }

    private func callPageAction(_ method: String, id: String, kind: TabNavigationSnapshot.PageAction.Item.Kind? = nil,
                                completion: ((Bool) -> Void)? = nil) {
        guard let webview else { return }
        webview.callAsyncJavaScript(
            "return window.__polarisIosViewport?.documentId === documentId && window.__polarisIosPageAction?.[method](id, kind) === true;",
            arguments: ["documentId": documentId, "id": id, "method": method, "kind": kind?.rawValue ?? ""], in: nil, in: .page,
            completionHandler: { result in completion?((try? result.get()) as? Bool == true) }
        )
    }

    private static func pin(_ view: UIView, to parent: UIView) -> [NSLayoutConstraint] {
        [view.topAnchor.constraint(equalTo: parent.topAnchor),
         view.bottomAnchor.constraint(equalTo: parent.bottomAnchor),
         view.leadingAnchor.constraint(equalTo: parent.leadingAnchor),
         view.trailingAnchor.constraint(equalTo: parent.trailingAnchor)]
    }

    private static func pin(_ view: UIView, to guide: UILayoutGuide) -> [NSLayoutConstraint] {
        [view.topAnchor.constraint(equalTo: guide.topAnchor),
         view.bottomAnchor.constraint(equalTo: guide.bottomAnchor),
         view.leadingAnchor.constraint(equalTo: guide.leadingAnchor),
         view.trailingAnchor.constraint(equalTo: guide.trailingAnchor)]
    }
}
