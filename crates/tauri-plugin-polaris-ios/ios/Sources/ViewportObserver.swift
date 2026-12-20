import Foundation
import ObjectiveC
import UIKit
import WebKit
import os

private struct ReservedViewportRegion: Encodable, Equatable {
    let kind: String
    let x: Double
    let y: Double
    let width: Double
    let height: Double
}

private struct ViewportRect: Encodable, Equatable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init?(_ frame: CGRect, in bounds: CGRect) {
        let rect = frame.intersection(bounds)
        guard !rect.isEmpty, !rect.isInfinite, rect.minX.isFinite, rect.minY.isFinite,
              rect.width.isFinite, rect.height.isFinite else { return nil }
        x = rect.minX - bounds.minX
        y = rect.minY - bounds.minY
        width = rect.width
        height = rect.height
    }
}

private struct VerticalBarViewportLayout: Encodable, Equatable {
    let frame: ViewportRect
    let statusBar: ViewportRect?
}

private struct ViewportSnapshot: Encodable, Equatable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double
    let windowAspectRatio: Double?
    let top: Double
    let right: Double
    let bottom: Double
    let left: Double
    let horizontalSizeClass: String
    let verticalSizeClass: String
    let isPad: Bool
    let fontScale: Double
    let keyboardVisibleBottom: Double
    let verticalBarEdge: String
    let verticalBarSide: String
    let portraitBottomSide: String?
    let verticalBarLayout: VerticalBarViewportLayout?
    let reservedRegions: [ReservedViewportRegion]
}

private final class KeyboardLayoutProbe: UIView {
    var didLayout: (() -> Void)?
    override func layoutSubviews() { super.layoutSubviews(); didLayout?() }
}

/// Signals belong to the supplied WebView's scene, never the application's
/// global view controller or a device model. iOS 27.1 signals come from UIKit;
/// earlier systems provide the same window and size-class measurements.
final class ViewportObserver: UIView {
    var windowChanged: (() -> Void)?
    var documentLoadStarted: (() -> Void)?
    private(set) var documentGeneration: UInt64 = 0
    /// Only a foldable ever reports a hinge, folded or not.
    private(set) var hasHinge = false
    private weak var webview: WKWebView?
    private let keyboardProbe = KeyboardLayoutProbe()
    private var loadingObservation: NSKeyValueObservation?
    private weak var themeScene: UIWindowScene?
    private var themeRegistration: (any UITraitChangeRegistration)?
    private var traitRegistration: (any UITraitChangeRegistration)?
    private var barTraitRegistration: (any UITraitChangeRegistration)?
    private var barGuideEdge: UIRectEdge?
    private var barGuide: UILayoutGuide?
    private var reservedRegions: [ReservedViewportRegion] = []
    private var regionBounds: CGRect?
    private weak var regionWindow: UIWindow?
    private var queued = false
    private var forceQueued = false
    private var inFlight = false
    private var pending: (ViewportSnapshot, UInt64)?
    private var delivered: ViewportSnapshot?
    private static var sequence: UInt64 = 0
    private var lifetime: UInt64 = 0
    private var detached = false
    private let logger = Logger(subsystem: "com.polaris.app", category: "Viewport")

    init(webview: WKWebView) {
        self.webview = webview
        super.init(frame: webview.bounds)
        autoresizingMask = [.flexibleWidth, .flexibleHeight]
        backgroundColor = .clear
        isOpaque = false
        isUserInteractionEnabled = false
        accessibilityElementsHidden = true
        // The guide belongs to this scene's observer. Hidden keyboards use the
        // view bottom; four safe insets are already reported independently.
        keyboardLayoutGuide.usesBottomSafeArea = false
        // A single full-width bottom limit models the docked keyboard only.
        // Floating keyboards need rectangle-aware placement, not this limit.
        keyboardLayoutGuide.followsUndockedKeyboard = false
        keyboardProbe.translatesAutoresizingMaskIntoConstraints = false
        keyboardProbe.isUserInteractionEnabled = false
        keyboardProbe.isOpaque = false
        addSubview(keyboardProbe)
        // A guide change need not resize our full WebView-sized observer.
        // This probe's height does change, ensuring a layout callback follows
        // the actual guide, including interactive keyboard movement.
        NSLayoutConstraint.activate([
            keyboardProbe.topAnchor.constraint(equalTo: topAnchor),
            keyboardProbe.leadingAnchor.constraint(equalTo: leadingAnchor),
            keyboardProbe.trailingAnchor.constraint(equalTo: trailingAnchor),
            keyboardProbe.bottomAnchor.constraint(equalTo: keyboardLayoutGuide.topAnchor),
        ])
        keyboardProbe.didLayout = { [weak self] in self?.refresh() }
        if #available(iOS 27.1, *) {
            addInteraction(UIHingeInteraction { [weak self] _, update in
                if update.hinge != nil { self?.hasHinge = true }
            })
        }
    }
    required init?(coder: NSCoder) { nil }

    func observes(_ webview: WKWebView) -> Bool { self.webview === webview && !detached }

    override func layoutSubviews() {
        super.layoutSubviews()
        // Read during UIKit's observation-tracked layout, before asynchronous
        // JavaScript coalescing. Bounds need not change when a region changes.
        if #available(iOS 27.1, *), let webview {
            let bounds = webview.bounds
            reservedRegions = [UIView.ReservedRegion.Kind.division, .occlusion].flatMap { kind in
                webview.reservedRegions(kind: kind).compactMap { region in
                    guard region.isActive else { return nil }
                    // frame already includes UIKit's interaction margins.
                    // Keep zero-thickness division lines; they still partition.
                    let rect = region.frame.intersection(bounds)
                    guard !rect.isNull, !rect.isInfinite,
                          rect.minX.isFinite, rect.minY.isFinite,
                          rect.width.isFinite, rect.height.isFinite else { return nil }
                    return ReservedViewportRegion(kind: kind == .division ? "division" : "occlusion",
                        x: rect.minX - bounds.minX, y: rect.minY - bounds.minY,
                        width: rect.width, height: rect.height)
                }
            }
        } else { reservedRegions = [] }
        regionBounds = webview?.bounds
        regionWindow = webview?.window
        refresh()
    }
    @available(iOS 27.1, *)
    private static func barLayout(for webview: WKWebView, guide: UILayoutGuide) -> VerticalBarViewportLayout? {
        guard let scene = webview.window?.windowScene, let status = scene.statusBarManager else { return nil }
        let bounds = webview.bounds
        guard let frame = ViewportRect(guide.layoutFrame, in: bounds) else { return nil }
        if status.isStatusBarHidden { return VerticalBarViewportLayout(frame: frame, statusBar: nil) }
        let statusFrame = status.statusBarFrame
        guard !statusFrame.isEmpty, !statusFrame.isInfinite, statusFrame.minX.isFinite, statusFrame.minY.isFinite,
              statusFrame.width.isFinite, statusFrame.height.isFinite else { return nil }
        let localStatus = scene.effectiveGeometry.coordinateSpace.convert(statusFrame, to: webview)
        return VerticalBarViewportLayout(frame: frame, statusBar: ViewportRect(localStatus, in: bounds))
    }

    override func safeAreaInsetsDidChange() { super.safeAreaInsetsDidChange(); setNeedsLayout(); refresh() }
    override func didMoveToWindow() {
        super.didMoveToWindow()
        defer { windowChanged?() }
        if window == nil { releaseObservations(); return }
        guard !detached, let webview else { return }
        ScreenOrientation.attach(to: window)
        TurnCover.install(for: self, in: window?.rootViewController)
        let scene = window?.windowScene
        if themeScene !== scene {
            releaseThemeObservation()
            themeScene = scene
            // A window or native sheet can override the WebView's effective
            // style. The scene still reports the system choice in that window.
            themeRegistration = scene?.registerForTraitChanges([UITraitUserInterfaceStyle.self]) {
                [weak self] (_: UIWindowScene, _: UITraitCollection) in self?.publishSystemTheme()
            }
        }
        publishSystemTheme()
        if traitRegistration == nil {
            traitRegistration = registerForTraitChanges([UITraitHorizontalSizeClass.self, UITraitVerticalSizeClass.self, UITraitPreferredContentSizeCategory.self, UITraitLayoutDirection.self]) {
                (view: ViewportObserver, _: UITraitCollection) in view.setNeedsLayout(); view.refresh()
            }
        }
        if #available(iOS 27.1, *), barTraitRegistration == nil {
            barTraitRegistration = registerForTraitChanges(UITraitCollection.systemTraitsAffectingVerticalBarEdge) {
                (view: ViewportObserver, _: UITraitCollection) in view.setNeedsLayout(); view.refresh()
            }
        }
        if loadingObservation == nil {
            // WKWebView.loading is explicitly KVO-compliant. This supplements
            // creation-time load() without replacing Tauri's navigation delegate.
            loadingObservation = webview.observe(\.isLoading, options: [.new]) { [weak self] _, change in
                guard let loading = change.newValue else { return }
                if Thread.isMainThread {
                    MainActor.assumeIsolated { self?.documentLoadingChanged(loading) }
                } else {
                    DispatchQueue.main.async { [weak self] in self?.documentLoadingChanged(loading) }
                }
            }
        }
        setNeedsLayout()
        refresh(force: true)
    }

    private func documentLoadingChanged(_ loading: Bool) {
        if loading {
            documentGeneration &+= 1
            documentLoadStarted?()
        } else {
            publishSystemTheme()
            refresh(force: true)
        }
    }

    private func publishSystemTheme() {
        let value: String
        switch window?.windowScene?.traitCollection.userInterfaceStyle ?? .unspecified {
        case .dark: value = "'dark'"
        case .light: value = "'light'"
        default: value = "undefined"
        }
        webview?.evaluateJavaScript("""
        (() => {
          const theme = \(value);
          if (window.__polarisIosSystemTheme === theme) return;
          window.__polarisIosSystemTheme = theme;
          window.dispatchEvent(new Event('polaris-ios-system-theme-change'));
        })();
        """, completionHandler: nil)
    }

    private func releaseThemeObservation() {
        if let themeRegistration { themeScene?.unregisterForTraitChanges(themeRegistration) }
        themeRegistration = nil
        themeScene = nil
    }

    func detach() {
        detached = true
        releaseObservations()
        removeFromSuperview()
        webview = nil
    }
    private func releaseObservations() {
        loadingObservation?.invalidate()
        loadingObservation = nil
        releaseThemeObservation()
        if let traitRegistration { unregisterForTraitChanges(traitRegistration) }
        traitRegistration = nil
        if let barTraitRegistration { unregisterForTraitChanges(barTraitRegistration) }
        barTraitRegistration = nil
        barGuide = nil
        barGuideEdge = nil
        reservedRegions = []
        regionBounds = nil
        regionWindow = nil
        lifetime += 1
        // A submitted evaluation cannot be cancelled by leaving its window.
        // Keep its physical slot until that call's actual callback returns.
        pending = nil
        delivered = nil
    }

    func refresh(force: Bool = false) {
        guard !detached else { return }
        forceQueued = forceQueued || force
        guard !queued else { return }
        queued = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.queued = false
            let force = self.forceQueued
            self.forceQueued = false
            // A card only borrows the web view. The page keeps its own metrics.
            guard !self.detached, let webview = self.webview, !(webview.superview is SheetCardSlot), let window = webview.window,
                  webview.bounds.width > 0, webview.bounds.height > 0 else { return }
            var barEdge = "unspecified", barSide = "unspecified"
            if #available(iOS 27.1, *) {
                switch webview.traitCollection.verticalBarEdge {
                case .leading: barEdge = "leading"
                case .trailing: barEdge = "trailing"
                default: break
                }
                if barEdge != "unspecified" {
                    let leadingIsLeft = webview.effectiveUserInterfaceLayoutDirection == .leftToRight
                    let left = (barEdge == "leading") == leadingIsLeft
                    barSide = left ? "left" : "right"
                    let edge: UIRectEdge = left ? .left : .right
                    if self.barGuideEdge != edge {
                        // Attach before flushing the owning view's layout. A
                        // guide created by the child during layout has no frame yet.
                        self.barGuide = webview.layoutGuide(for: .bar(onEdge: edge, extent: 80))
                        self.barGuideEdge = edge
                        webview.setNeedsLayout()
                    }
                    webview.layoutIfNeeded()
                }
            }
            // A trait/window callback can arrive before its scheduled layout.
            // Complete tracked capture first, then pair it with current bounds.
            if self.regionBounds != webview.bounds || self.regionWindow !== webview.window {
                self.setNeedsLayout()
            }
            self.layoutIfNeeded()
            guard self.regionBounds == webview.bounds,
                  self.regionWindow === webview.window else { return }
            let bounds = webview.bounds
            let barLayout: VerticalBarViewportLayout?
            if #available(iOS 27.1, *), let guide = self.barGuide, barSide != "unspecified" {
                barLayout = Self.barLayout(for: webview, guide: guide)
            } else {
                barLayout = nil
            }
            var insets = webview.safeAreaInsets
            // A navigation bar laid out along the side still insets the top, only on pages that show one.
            // The page needs room there for the screen corner it reaches instead, the one away from the bar.
            if #available(iOS 27.1, *), barSide != "unspecified" {
                let beside = window.edgeInsets(for: .safeArea(cornerAdaptation: .horizontal))
                let corner = min(window.edgeInsets(for: .safeArea(cornerAdaptation: .vertical)).top,
                                 barSide == "left" ? beside.right : beside.left)
                insets.top = max(0, max(window.safeAreaInsets.top, corner) - webview.convert(bounds, to: window).minY)
            }
            let keyboardFrame = self.convert(self.keyboardLayoutGuide.layoutFrame, to: webview)
            let keyboardIntersection = bounds.intersection(keyboardFrame)
            let keyboardVisibleBottom = keyboardIntersection.isNull || keyboardIntersection.isEmpty
                ? bounds.height
                : max(0, min(bounds.height, keyboardIntersection.minY - bounds.minY))
            let windowSize = window.bounds.size
            let portraitBottomSide: String?
            switch window.windowScene?.effectiveGeometry.interfaceOrientation {
            case .landscapeLeft: portraitBottomSide = "left"
            case .landscapeRight: portraitBottomSide = "right"
            default: portraitBottomSide = nil
            }
            let snapshot = ViewportSnapshot(x: bounds.minX, y: bounds.minY, width: bounds.width, height: bounds.height,
                windowAspectRatio: windowSize.height > 0 ? windowSize.width / windowSize.height : nil,
                top: insets.top, right: insets.right, bottom: insets.bottom, left: insets.left,
                horizontalSizeClass: Self.sizeClass(webview.traitCollection.horizontalSizeClass),
                verticalSizeClass: Self.sizeClass(webview.traitCollection.verticalSizeClass),
                isPad: webview.traitCollection.userInterfaceIdiom == .pad,
                fontScale: UIFontMetrics(forTextStyle: .body).scaledValue(for: 16, compatibleWith: webview.traitCollection) / 16,
                keyboardVisibleBottom: keyboardVisibleBottom,
                verticalBarEdge: barEdge, verticalBarSide: barSide, portraitBottomSide: portraitBottomSide, verticalBarLayout: barLayout,
                reservedRegions: self.reservedRegions)
            if !force {
                if snapshot == self.pending?.0 { return }
                // Delivered A cannot suppress a return to A while B is in flight.
                if !self.inFlight && self.pending == nil && snapshot == self.delivered { return }
            }
            Self.sequence += 1
            self.pending = (snapshot, Self.sequence)
            self.deliver()
        }
    }

    private func deliver() {
        guard !inFlight, !detached, let webview, webview.window != nil,
              let (snapshot, sequence) = pending else { return }
        pending = nil
        let payload: String
        do {
            guard let json = String(data: try JSONEncoder().encode(snapshot), encoding: .utf8) else { return }
            payload = json
        } catch { logger.error("Viewport snapshot is invalid: \(error.localizedDescription, privacy: .public)"); return }
        inFlight = true
        let lifetime = self.lifetime
        let canPublishDocument = !webview.isLoading
        // One evaluation is in flight; layout callbacks replace only the latest
        // pending value. The document also rejects any older sequence on replay.
        let script = """
        (() => {
          const value = \(payload), sequence = \(sequence);
          const previous = window.__polarisIosViewport;
          if (previous && previous.sequence > sequence) return;
          const documentId = previous?.documentId ?? (\(canPublishDocument) ?
            Array.from(crypto.getRandomValues(new Uint32Array(4)), x => x.toString(16).padStart(8, '0')).join('') : undefined);
          window.__polarisIosViewport = {value, sequence, documentId};
          const apply = () => {
            const root = document.documentElement, current = window.__polarisIosViewport;
            if (!root || !current) return;
            const value = current.value;
            root.dataset.iosHorizontalSizeClass = value.horizontalSizeClass;
            root.dataset.iosVerticalSizeClass = value.verticalSizeClass;
            root.toggleAttribute('data-ios-pad', value.isPad);
            root.dataset.iosLayoutSource = 'uikit-viewport';
            root.dataset.iosVerticalBarEdge = value.verticalBarEdge;
            root.dataset.iosVerticalBarSide = value.verticalBarSide;
            root.dataset.iosViewportXPoints = String(value.x);
            root.dataset.iosViewportYPoints = String(value.y);
            root.dataset.iosViewportWidthPoints = String(value.width);
            root.dataset.iosViewportHeightPoints = String(value.height);
            root.dataset.iosKeyboardVisibleBottomPoints = String(value.keyboardVisibleBottom);
            root.style.setProperty('--font-scale', String(value.fontScale));
            // Focus zoom and rotation can change innerWidth before the layout
            // viewport. Convert points against the document's layout width.
            const scale = root.clientWidth > 0 && value.width > 0 ? root.clientWidth / value.width : 1;
            root.style.setProperty('--ios-keyboard-visible-bottom', String(value.keyboardVisibleBottom * scale) + 'px');
            for (const [edge, inset] of [['t',value.top], ['r',value.right], ['b',value.bottom], ['l',value.left]]) {
              root.style.setProperty('--safe-' + edge, String(Math.max(0, inset) * scale) + 'px');
            }
            window.dispatchEvent(new Event('polaris-ios-viewport-change'));
          };
          if (document.documentElement) apply();
          else if (!window.__polarisIosViewportReady) {
            window.__polarisIosViewportReady = true;
            document.addEventListener('DOMContentLoaded', apply, {once: true});
          }
        })();
        """
        webview.evaluateJavaScript(script) { [weak self] _, error in
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.inFlight = false
                guard !self.detached else { return }
                if self.lifetime == lifetime {
                    if let error { self.logger.error("Viewport delivery failed: \(error.localizedDescription, privacy: .public)") }
                    else { self.delivered = snapshot }
                }
                self.deliver()
            }
        }
    }

    private static func sizeClass(_ value: UIUserInterfaceSizeClass) -> String {
        switch value { case .compact: return "compact"; case .regular: return "regular"; default: return "unspecified" }
    }
}

@MainActor
enum ScreenOrientation {
    private static let key = "followScreenOrientation"
    private static let lockedAxes = NSMapTable<UIWindowScene, NSNumber>.weakToStrongObjects()
    private static let logger = Logger(subsystem: "com.polaris.app", category: "ScreenOrientation")
    private static var controllerHook: Bool?

    static var followsSystem: Bool { UserDefaults.standard.object(forKey: key) as? Bool ?? true }

    static func installLegacyDelegate() {
        if #available(iOS 26.0, *) { return }
        // UIKit discovers its optional delegate callbacks at startup. Tao has
        // registered this class, but has not yet called UIApplicationMain.
        let selector = #selector(UIApplicationDelegate.application(_:supportedInterfaceOrientationsFor:))
        let block: @convention(block) (AnyObject, UIApplication, UIWindow?) -> UInt = { _, _, window in
            MainActor.assumeIsolated { legacyMask(for: window).rawValue }
        }
        guard let target = NSClassFromString("AppDelegate"), let type = objc_getProtocol("UIApplicationDelegate"),
              let encoding = protocol_getMethodDescription(type, selector, false, true).types,
              addMethod(to: target, selector, encoding: encoding, block: block) else {
            logger.error("The Tao orientation delegate callback could not be installed")
            return
        }
    }

    private static func addMethod(to target: AnyClass, _ selector: Selector, encoding: UnsafePointer<CChar>, block: Any) -> Bool {
        let implementation = imp_implementationWithBlock(block)
        if class_addMethod(target, selector, implementation, encoding) { return true }
        imp_removeBlock(implementation)
        return false
    }

    static func attach(to window: UIWindow?) {
        guard let window, let root = taoRoot(of: window) else { return }
        guard #available(iOS 26.0, *) else {
            if !followsSystem, legacyAxis(in: window, capture: true) != nil {
                root.setNeedsUpdateOfSupportedInterfaceOrientations()
            }
            return
        }
        if controllerHook == nil {
            let selector = #selector(getter: UIViewController.prefersInterfaceOrientationLocked)
            let block: @convention(block) (UIViewController) -> Bool = { _ in
                MainActor.assumeIsolated { !followsSystem }
            }
            if let method = class_getInstanceMethod(UIViewController.self, selector), let encoding = method_getTypeEncoding(method) {
                controllerHook = addMethod(to: type(of: root), selector, encoding: encoding, block: block)
            } else {
                controllerHook = false
            }
            if controllerHook == false { logger.error("The Tao orientation lock preference could not be installed") }
        }
        if controllerHook == true && !followsSystem {
            root.setNeedsUpdateOfPrefersInterfaceOrientationLocked()
        }
    }

    private static func taoRoot(of window: UIWindow?) -> UIViewController? {
        guard let root = window?.rootViewController, NSStringFromClass(type(of: root)) == "TaoUIViewController" else { return nil }
        return root
    }

    private static func legacyAxis(in window: UIWindow, capture: Bool) -> UIInterfaceOrientationMask? {
        guard window.traitCollection.userInterfaceIdiom == .phone,
              let scene = window.windowScene, scene.session.role == .windowApplication else { return nil }
        if let existing = lockedAxes.object(forKey: scene) {
            return UIInterfaceOrientationMask(rawValue: existing.uintValue)
        }
        guard capture else { return nil }
        let orientation = scene.effectiveGeometry.interfaceOrientation
        guard orientation.isLandscape || orientation.isPortrait else { return nil }
        let axis: UIInterfaceOrientationMask = orientation.isLandscape ? .landscape : .portrait
        lockedAxes.setObject(NSNumber(value: axis.rawValue), forKey: scene)
        return axis
    }

    private static func legacyMask(for window: UIWindow?) -> UIInterfaceOrientationMask {
        let idiom = window?.traitCollection.userInterfaceIdiom ?? UIDevice.current.userInterfaceIdiom
        let supported: UIInterfaceOrientationMask = idiom == .pad ? .all : .allButUpsideDown
        guard !followsSystem, let window, let root = taoRoot(of: window),
              let locked = legacyAxis(in: window, capture: window.isKeyWindow) else { return supported }
        // A full-screen native presenter can require another axis. UIKit must
        // still have a common orientation for its window and controller.
        var presented = root.presentedViewController
        while let next = presented?.presentedViewController { presented = next }
        if let presented, presented.supportedInterfaceOrientations.intersection(locked).isEmpty { return supported }
        return locked
    }

    static func setFollowingSystem(_ value: Bool, windows: Set<UIWindow>) {
        guard value != followsSystem else { return }
        if #unavailable(iOS 26.0) {
            lockedAxes.removeAllObjects()
            if !value {
                for window in windows { _ = legacyAxis(in: window, capture: true) }
            }
        }
        UserDefaults.standard.set(value, forKey: key)
        for window in windows {
            guard let root = taoRoot(of: window) else { continue }
            if #available(iOS 26.0, *) {
                if controllerHook == true { root.setNeedsUpdateOfPrefersInterfaceOrientationLocked() }
            } else {
                root.setNeedsUpdateOfSupportedInterfaceOrientations()
            }
        }
    }
}
