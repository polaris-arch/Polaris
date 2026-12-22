import CryptoKit
import Darwin
import Foundation
import LocalAuthentication
import MarketplaceKit
import NetworkExtension
import os
import StoreKit
import Tauri
import WebKit
import UIKit

private struct StartArgs: Decodable {
    let configContent: String; let requestID: String; let managedBootstrap: Bool?; let expectedDirectorySourceIdentity: String?
    let legacyRecoveryDigest: String?
    let measurementCapture: String?
    let ruleChecks: [String]?
    let ruleCheckEvents: Channel?
}
private struct RebindStartArgs: Decodable { let requestID: String; let configContent: String?; let measurementCapture: String? }
private struct RuleCheckResult: Encodable { let validation: String; let validationError: String }
// The provider spends at most 4 s on checks. Past this window the start
// activates unchanged and a late rebindStart is refused.
private let vpnRulePreflightSeconds = 8.0
private struct StopArgs: Decodable {
    let requestID: String; let observationNonce: String; let stopOnly: Bool?; let ordinaryStop: Bool?
    let expectedStartRequestID: String?; let expectedSessionID: String?
    let expectedConfigDigest: String?; let expectedExtensionGeneration: UInt64?
}
private struct RecoveryFenceArgs: Decodable {
    let sessionID: String; let requestID: String; let configDigest: String
    let legacyRecovery: Bool?; let localRequestID: String?
    var identity: [String: Any] { ["sessionID": sessionID, "requestID": requestID, "configDigest": configDigest] }
}
private struct CurrentObserveArgs: Decodable {
    let observationNonce: String
    let includeMeasurement: Bool?
    let includeNetworkCanary: Bool?
}
private struct RevokeArgs: Decodable { let expectedStartRequestID: String; let stopRequestID: String }
private struct ObserveArgs: Decodable {
    let sessionID: String; let requestID: String; let configDigest: String
    let extensionGeneration: UInt64; let observationNonce: String
    let routeExclusions: String?
    var identity: [String: Any] { ["sessionID": sessionID, "requestID": requestID, "configDigest": configDigest] }
}
private struct TrafficHistoryArgs: Decodable {
    struct Cursor: Decodable { let sourceEpoch: String; let sequence: UInt64 }
    let sessionID: String; let requestID: String; let configDigest: String
    let extensionGeneration: UInt64; let observationNonce: String; let after: Cursor?
    var identity: [String: Any] { ["sessionID": sessionID, "requestID": requestID, "configDigest": configDigest] }
}
private struct LoadedVpnManager {
    let manager: NETunnelProviderManager?
    let existing: Bool
}
private struct StatusArgs: Decodable { let checkDisconnect: Bool? }
private struct StatusEventsArgs: Decodable { let events: Channel }
private struct ScreenOrientationArgs: Decodable { let followScreenOrientation: Bool? }
private struct PrivacyShieldArgs: Decodable { let enabled: Bool }
private struct DeviceOwnerAuthArgs: Decodable { let reason: String; let locked: Bool }

private final class VpnOperation {
    let invoke: Invoke
    let generation: UInt64
    let kind: String
    let requestID: String
    var manager: NETunnelProviderManager?
    var started = false
    var completed = false
    var readingReady = false
    var managedConfig: String?
    var managedMeasurementCapture: String?
    var expectedDirectorySourceIdentity: String?
    var managedActivationPending = false
    var managedActivationGeneration: UInt64?
    var ruleChecks: [String] = []
    var ruleCheckEvents: Channel?
    // Taken once: by a check reply without rejection, the host's rebindStart
    // answer or the preflight deadline. A rebind runs only while it is awaited.
    var preflightContinuation: ((config: String, capture: String?, invoke: Invoke)?) -> Void = { _ in }
    var preflightPending = false
    var rebindAwaited = false
    var legacyRecoveryDigest: String?
    var failedStopRecovery: VpnFailedStopRecovery?
    var identity: [String: Any]?
    var startIntent: VpnStartIntent?
    var observer: NSObjectProtocol?
    var deadline: DispatchWorkItem?
    var stopArgs: StopArgs?
    var submittedStop: VpnUnconfirmedStop?
    var awaitingStopObservation = false
    var stopObservation: [String: Any]?
    var readingStopped = false
    init(_ invoke: Invoke, generation: UInt64, kind: String, requestID: String) {
        self.invoke = invoke; self.generation = generation; self.kind = kind; self.requestID = requestID
    }
}

final class VpnPlugin: Plugin {
    private let measurementDevice = MeasurementDeviceObserver()
    private let viewportObservers = NSMapTable<WKWebView, ViewportObserver>(keyOptions: .weakMemory, valueOptions: .strongMemory)
    private var systemTabNavigation: SystemTabNavigation?
    private var retiredTabDocumentId: String?
    private var privacyShield: PrivacyShield?
    private final class PrivacyPolicyRequest: Sendable {}
    private var privacyPolicyRequest: PrivacyPolicyRequest?
    private var quickConnect: QuickConnectBridge?

    override func load(webview: WKWebView) {
        super.load(webview: webview)
        // Before the first document, which asks as soon as it runs.
        if quickConnect == nil { quickConnect = MainActor.assumeIsolated { QuickConnectBridge(webview: webview) { [weak self] reason in
            let event: JsonObject = ["quickRefusal": reason]
            self?.statusEvents?.send(event)
        } } }
        DispatchQueue.main.async { [weak self, weak webview] in
            guard let self, let webview else { return }
            if self.privacyShield == nil {
                self.privacyShield = PrivacyShield(rendererColor: { [weak webview] in webview?.themeColor }) {
                    [weak webview] ready in
                    guard let webview else { return false }
                    webview.callAsyncJavaScript(
                        "await window.__polarisPrivacyResume?.()", arguments: [:], in: nil, in: .page
                    ) { _ in ready() } // Preserve existing missing-hook/error completion behavior.
                    return true
                }
            }
            if let observer = self.viewportObservers.object(forKey: webview), observer.observes(webview) {
                observer.refresh(force: true)
                return
            }
            let observer = ViewportObserver(webview: webview)
            observer.windowChanged = { [weak self] in
                // UIKit can detach and reattach the content within a single tab change.
                // Only the host that owned navigation when it moved may be retired.
                guard let self, let navigation = self.systemTabNavigation else { return }
                DispatchQueue.main.async { [weak self, weak navigation] in
                    guard let self, let navigation, self.systemTabNavigation === navigation else { return }
                    self.reconcileSystemTabHost()
                }
            }
            observer.documentLoadStarted = { [weak self, weak webview] in
                guard let self, let webview, let navigation = self.systemTabNavigation,
                      navigation.uses(webview) else { return }
                self.retiredTabDocumentId = navigation.documentId
                self.releaseSystemTabHost(notify: true)
            }
            self.viewportObservers.setObject(observer, forKey: webview)
            webview.addSubview(observer)
            observer.refresh(force: true)
        }
    }

    // All preference operations and their callbacks run on the main queue.
    private var operation: VpnOperation?
    private var generation: UInt64 = 0
    private var uncertainSession: String?
    private var unconfirmedStop: VpnUnconfirmedStop?
    private var uncertainReason: String? {
        didSet { unconfirmedStop = nil }
    }
    private let preferenceMutation = VpnPreferenceMutation()
    private let startAdmission = VpnStartAdmission()
    private var submittedStart: VpnStartIntent?
    private var trafficReadManager: (manager: NETunnelProviderManager, owner: VpnLegacyRecoveryBinding.Identity, generation: UInt64)?
    // Status reads reuse one loaded manager: each load makes a new NE connection
    // whose session setup posts NEVPNStatusDidChange, so a load per wake would
    // wake Rust again. Only this connection's status changes wake Rust; a
    // configuration change, preference write or foreground entry drops it.
    private var statusManager: NETunnelProviderManager? {
        didSet {
            guard statusManager !== oldValue else { return }
            if statusManager == nil { statusEpoch &+= 1 } // a load begun before the drop must not refill it
            if let statusObserver { NotificationCenter.default.removeObserver(statusObserver) }
            statusObserver = statusManager.map {
                NotificationCenter.default.addObserver(forName: .NEVPNStatusDidChange, object: $0.connection,
                                                       queue: .main) { [weak self] _ in self?.statusEvents?.send(JsonObject()) }
            }
        }
    }
    private var statusObserver: NSObjectProtocol?
    private var statusEpoch: UInt64 = 0
    private var statusEvents: Channel?

    private func groupDirectory(create: Bool = false) throws -> URL {
        guard let container = AppGroupContainer.resolve()
        else { throw vpnError("App Group is unavailable. Sign the iOS App and Packet Tunnel with the same group.") }
        return try vpnAppGroupStorageDirectory(in: container, create: create)
    }

    private func directory() throws -> URL {
        try groupDirectory(create: true)
    }
    @objc func sharedDirectory(_ invoke: Invoke) {
        do { invoke.resolve(["path": try directory().path]) } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func excludeFromBackup(_ invoke: Invoke) {
        struct Args: Decodable { let path: String }
        do {
            var url = URL(fileURLWithPath: try invoke.parseArgs(Args.self).path)
            var values = URLResourceValues()
            values.isExcludedFromBackup = true
            try url.setResourceValues(values)
            invoke.resolve()
        } catch { invoke.reject(error.localizedDescription) }
    }

    // Both UIKit expiry and the Rust guard can finish the same request.
    @MainActor private var backgroundTasks: [Int: UIBackgroundTaskIdentifier] = [:]
    @MainActor private var nextBackgroundTask = 0

    @MainActor private func finishBackgroundTime(_ key: Int) {
        if let task = backgroundTasks.removeValue(forKey: key) {
            UIApplication.shared.endBackgroundTask(task)
        }
    }

    /// Only the App can carry a connection through its steps, and it may leave the foreground at
    /// any of them. Rust holds this time over the whole of a start, stop or restart.
    @objc func beginBackgroundTime(_ invoke: Invoke) {
        DispatchQueue.main.async { [self] in
            nextBackgroundTask += 1
            let key = nextBackgroundTask
            let task = UIApplication.shared.beginBackgroundTask { self.finishBackgroundTime(key) }
            guard task != .invalid else { invoke.resolve(); return }
            backgroundTasks[key] = task
            invoke.resolve(["task": key])
        }
    }

    @objc func endBackgroundTime(_ invoke: Invoke) {
        struct Args: Decodable { let task: Int }
        do {
            let key = try invoke.parseArgs(Args.self).task
            DispatchQueue.main.async { self.finishBackgroundTime(key); invoke.resolve() }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func reloadQuickControls(_ invoke: Invoke) {
        vpnReloadQuickControls()
        invoke.resolve()
    }

    /// Read-only conditions for the App scheduler, independent of NE lifecycle
    /// and its start/stop mutation queue. Unknown path cost stays JSON null.
    @objc func deviceConditions(_ invoke: Invoke) {
        DispatchQueue.main.async {
            invoke.resolve(self.measurementDevice.snapshot())
        }
    }

    @objc func wifiChoices(_ invoke: Invoke) {
        Task { @MainActor in
            var connected: [String] = []
            if let ssid = await NEHotspotNetwork.fetchCurrent()?.ssid {
                connected.append(ssid)
            }
            invoke.resolve(["connected": connected, "saved": [String]()])
        }
    }

    @objc func appUpdateSource(_ invoke: Invoke) {
        Task { @MainActor in
            let (source, appStoreId) = await Self.currentAppUpdateSource()
            var response = ["source": source]
            if let appStoreId {
                response["appStoreId"] = String(appStoreId)
            }
            invoke.resolve(response)
        }
    }

    private static func currentAppUpdateSource() async -> (String, UInt64?) {
        #if targetEnvironment(simulator)
        return ("development", nil)
        #else
        var appStore = false
        if let distributor = try? await AppDistributor.current {
            // The web case was added in 17.5. All other known distributors use their original installation source.
            switch distributor {
            case .appStore:
                appStore = true
            case .testFlight:
                return ("testFlight", nil)
            case .marketplace, .web, .other:
                return ("other", nil)
            @unknown default:
                return ("unknown", nil)
            }
        }

        // Sandbox alone does not distinguish TestFlight from development.
        if case .verified(let transaction)? = try? await AppTransaction.shared,
           transaction.bundleID == Bundle.main.bundleIdentifier {
            if transaction.environment == .production {
                return ("appStore", transaction.appID)
            }
            if !appStore, transaction.environment == .xcode {
                return ("development", nil)
            }
        }
        return (appStore ? "appStore" : "unknown", nil)
        #endif
    }

    /// Only a missing device passcode makes the privacy lock's system authentication
    /// unavailable; biometry failures still leave the passcode (design §4.0).
    @objc func deviceOwnerAuthAvailable(_ invoke: Invoke) {
        var error: NSError?
        let available = LAContext().canEvaluatePolicy(.deviceOwnerAuthentication, error: &error)
            || error?.code != LAError.passcodeNotSet.rawValue
        invoke.resolve(["available": available])
    }

    /// Same policy and options as tauri-plugin-biometric's `authenticate` with a device credential,
    /// but reports the raw `LAError` code: the plugin drops codes outside its table (such as the
    /// undocumented -1003 timeout), which the privacy lock would misread as the system being unavailable.
    @objc func authenticateDeviceOwner(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(DeviceOwnerAuthArgs.self)
            DispatchQueue.main.async {
                // Over the lock screen the prompt hides nothing: keep the privacy shield down meanwhile.
                if args.locked { self.privacyShield?.authenticating = true }
                let context = LAContext()
                context.touchIDAuthenticationAllowableReuseDuration = 0
                context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: args.reason) { success, error in
                    withExtendedLifetime(context) {}
                    // Non-LAError failures count as authenticationFailed, as in the plugin.
                    let code: Any = success ? NSNull() : (error as? LAError)?.code.rawValue ?? LAError.authenticationFailed.rawValue
                    DispatchQueue.main.async {
                        if args.locked { self.privacyShield?.authenticating = false }
                        invoke.resolve(["success": success, "errorCode": code])
                    }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @MainActor
    private func currentPrivacyPolicyMount() -> ViewportObserver.MountedDocument? {
        let views = viewportObservers.keyEnumerator().allObjects.compactMap { $0 as? WKWebView }.filter {
            $0.window?.windowScene?.activationState == .foregroundActive
        }
        guard views.count == 1, let webview = views.first, !webview.isLoading,
              let window = webview.window, let scene = window.windowScene,
              let observer = viewportObservers.object(forKey: webview), observer.observes(webview) else { return nil }
        return ViewportObserver.MountedDocument(webview: webview, observer: observer, window: window, scene: scene)
    }

    @MainActor
    private func applyPrivacyShieldRequest(_ enabled: Bool, _ invoke: Invoke) {
        guard let shield = privacyShield else {
            invoke.resolve(["shielded": false])
            return
        }
        // A plain false from the Web IPC is only a hint. A replacement
        // document can send it before its effective policy has loaded.
        let request = PrivacyPolicyRequest()
        privacyPolicyRequest = request
        if enabled {
            shield.enabled = true
            invoke.resolve(["shielded": true])
            return
        }
        guard shield.enabled else {
            invoke.resolve(["shielded": true])
            return
        }
        guard let mount = currentPrivacyPolicyMount(), let (webview, _) = mount.resolve() else {
            invoke.resolve(["shielded": false])
            return
        }
        webview.callAsyncJavaScript(
            "return window.__polarisReadPrivacyPolicyReady?.()?.enabled === false;",
            arguments: [:], in: nil, in: .page
        ) { result in
            guard self.privacyPolicyRequest === request, self.privacyShield === shield,
                  let (webview, _) = mount.resolve(),
                  self.currentPrivacyPolicyMount()?.resolve()?.webview === webview,
                  (try? result.get() as? Bool) == true else {
                invoke.resolve(["shielded": false])
                return
            }
            shield.enabled = false
            invoke.resolve(["shielded": true])
        }
    }

    @objc func setPrivacyShield(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(PrivacyShieldArgs.self)
            DispatchQueue.main.async {
                self.applyPrivacyShieldRequest(args.enabled, invoke)
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func screenOrientation(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(ScreenOrientationArgs.self)
            DispatchQueue.main.async {
                if let value = args.followScreenOrientation {
                    let windows = self.viewportObservers.keyEnumerator().allObjects.compactMap { ($0 as? WKWebView)?.window }
                    ScreenOrientation.setFollowingSystem(value, windows: Set(windows))
                }
                invoke.resolve(["followScreenOrientation": ScreenOrientation.followsSystem])
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @MainActor
    private func eligibleTabWebviews() -> [WKWebView] {
        viewportObservers.keyEnumerator().allObjects.compactMap { $0 as? WKWebView }.filter {
            systemTabNavigation?.hosts($0) == true || SystemTabNavigation.canHost($0)
        }
    }

    @MainActor
    private func releaseSystemTabHost(notify: Bool) {
        let navigation = systemTabNavigation
        systemTabNavigation = nil
        navigation?.detach(notify: notify)
    }

    @MainActor
    private func reconcileSystemTabHost() {
        guard let systemTabNavigation else { return }
        let webviews = eligibleTabWebviews()
        if webviews.count != 1 || !systemTabNavigation.hosts(webviews[0]) {
            releaseSystemTabHost(notify: true)
        }
    }

    @MainActor
    private func finishUnverifiedTabNavigation(_ invoke: Invoke, documentId: String?) {
        if let navigation = systemTabNavigation, documentId == nil || navigation.documentId == documentId {
            // The web shell restores its controls only after UIKit confirms release or hide.
            invoke.reject("Could not verify the active iOS tab navigation document.")
        } else {
            invoke.resolve(["managed": false])
        }
    }

    @objc func setTabNavigation(_ invoke: Invoke) {
        let snapshot = try? invoke.parseArgs(TabNavigationSnapshot.self)
        DispatchQueue.main.async {
            // Keep the Web controls on older systems. Layout-specific UIKit
            // features have their own availability checks in the native host.
            guard #available(iOS 27.0, *) else {
                invoke.resolve(["managed": false])
                return
            }
            if self.systemTabNavigation?.documentId == snapshot?.documentId {
                self.reconcileSystemTabHost()
            }
            let webviews = self.eligibleTabWebviews()
            guard let snapshot, snapshot.accepts(),
                  webviews.count == 1, let webview = webviews.first, !webview.isLoading,
                  let window = webview.window, let scene = window.windowScene,
                  let observer = self.viewportObservers.object(forKey: webview),
                  // Other phones never stand their bar on the side. The page draws one style for both orientations there.
                  observer.hasHinge || webview.traitCollection.userInterfaceIdiom == .pad,
                  self.retiredTabDocumentId != snapshot.documentId else {
                self.finishUnverifiedTabNavigation(invoke, documentId: snapshot?.documentId)
                return
            }
            let mount = ViewportObserver.MountedDocument(
                webview: webview, observer: observer, window: window, scene: scene
            )
            let host = self.systemTabNavigation
            webview.callAsyncJavaScript(
                "return window.__polarisIosViewport?.documentId === documentId;",
                arguments: ["documentId": snapshot.documentId], in: nil, in: .page
            ) { result in
                // A WebView can move without loading another document. A
                // reply must not mount or change navigation in its next window.
                guard let (webview, observer) = mount.resolve(),
                      self.retiredTabDocumentId != snapshot.documentId,
                      self.systemTabNavigation === host,
                      (try? result.get() as? Bool) == true,
                      self.eligibleTabWebviews() == [webview] else {
                    self.finishUnverifiedTabNavigation(invoke, documentId: snapshot.documentId)
                    return
                }
                let managed = self.applyTabNavigation(snapshot, to: webview)
                observer.refresh()
                invoke.resolve(["managed": managed])
            }
        }
    }

    @available(iOS 27.0, *) @MainActor
    private func applyTabNavigation(_ snapshot: TabNavigationSnapshot, to webview: WKWebView) -> Bool {
        if let navigation = systemTabNavigation, navigation.documentId != snapshot.documentId {
            releaseSystemTabHost(notify: false)
        }
        if let navigation = systemTabNavigation {
            guard navigation.apply(snapshot) else {
                releaseSystemTabHost(notify: false)
                return false
            }
        } else if !snapshot.visible {
            // The web document first opts in while keeping the tab bar hidden.
            systemTabNavigation = SystemTabNavigation(webview: webview, snapshot: snapshot)
        }
        guard systemTabNavigation?.hosts(webview) == true else {
            releaseSystemTabHost(notify: false)
            return false
        }
        return true
    }

    /// Read-only status must not manufacture a manager or save preferences.
    private func loadManager(create: Bool, _ completion: @escaping (Result<LoadedVpnManager, Error>) -> Void) {
        guard let bundleID = Bundle.main.bundleIdentifier else { completion(.failure(vpnError("App bundle ID is unavailable"))); return }
        let providerID = bundleID + ".PacketTunnel"
        NETunnelProviderManager.loadAllFromPreferences { managers, error in
            DispatchQueue.main.async {
                if let error { completion(.failure(error)); return }
                let matches = (managers ?? []).filter {
                    ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == providerID
                }
                guard matches.count <= 1 else {
                    completion(.failure(vpnError("Multiple Polaris VPN profiles exist; remove the duplicate in Settings."))); return
                }
                if let manager = matches.first { completion(.success(LoadedVpnManager(manager: manager, existing: true))); return }
                guard create else { completion(.success(LoadedVpnManager(manager: nil, existing: false))); return }
                let manager = NETunnelProviderManager()
                let configuration = NETunnelProviderProtocol()
                configuration.providerBundleIdentifier = providerID
                configuration.serverAddress = "Polaris"
                manager.protocolConfiguration = configuration
                manager.localizedDescription = "Polaris"
                completion(.success(LoadedVpnManager(manager: manager, existing: false)))
            }
        }
    }

    private func loadManagerForStart(_ op: VpnOperation, _ completion: @escaping (Result<(NETunnelProviderManager, [String: Any]), Error>) -> Void) {
        loadManager(create: op.legacyRecoveryDigest == nil) { result in
            do {
                let loaded: LoadedVpnManager
                do { loaded = try result.get() } catch { throw vpnError(vpnStartFailure(error, stage: "load")) }
                guard let manager = loaded.manager else { throw vpnError("VPN manager is unavailable") }
                self.readSnapshot(manager, profileExists: loaded.existing, checkDisconnect: true, startOperation: op) {
                    completion($0.map { (manager, $0) })
                }
            } catch { completion(.failure(error)) }
        }
    }

    private func begin(_ invoke: Invoke, kind: String, requestID: String) -> VpnOperation? {
        guard operation == nil else { rejectUndispatched(invoke, kind: kind, requestID: requestID, "A VPN operation is already in progress"); return nil }
        guard kind == "stop" || !preferenceMutation.pending else {
            rejectUndispatched(invoke, kind: kind, requestID: requestID, "A previous VPN preference write has not completed; no new profile mutation can be accepted"); return nil
        }
        generation += 1
        let op = VpnOperation(invoke, generation: generation, kind: kind, requestID: requestID)
        if kind == "start" {
            guard let intent = startAdmission.admit(requestID) else {
                rejectUndispatched(invoke, kind: kind, requestID: requestID, "StartCancelled: This VPN start request was revoked before dispatch"); return nil
            }
            op.startIntent = intent
        }
        operation = op
        armDeadline(op)
        return op
    }
    /// Covers load/reload preferences and NE status changes. A start disarms it
    /// while save waits on the system permission sheet: that wait is user time,
    /// and only the save callback can tell a denial from a slow approval.
    private func armDeadline(_ op: VpnOperation) {
        let deadline = DispatchWorkItem {
            guard self.current(op) else { return }
            if op.started || op.kind == "stop" {
                let reason = "A VPN operation timed out; extension completion is unknown. Stop the VPN and inspect its lifecycle report before retrying."
                if op.kind == "stop" {
                    self.recordStopUncertainty(op, reason: reason)
                } else {
                    self.uncertainSession = op.identity?["sessionID"] as? String
                    self.uncertainReason = reason
                }
            }
            if op.kind == "start", let intent = op.startIntent, op.started {
                self.stopSubmittedStart(intent, stopRequestID: freshVpnRequestID("timeout"), automaticFailure: true)
            }
            self.finish(op, error: vpnError("StartupFailed: VPN \(op.kind) timed out; completion and cleanup are unknown. Check system VPN status before retrying."))
        }
        op.deadline = deadline
        DispatchQueue.main.asyncAfter(deadline: .now() + (op.kind == "start" ? 40 : 25), execute: deadline)
    }
    /// A start refused here never reached startVPNTunnel, so it carries the
    /// no-store proof that lets the host admit the next start.
    private func rejectUndispatched(_ invoke: Invoke, kind: String, requestID: String, _ message: String) {
        let intent = kind == "start" ? VpnStartIntent(requestID) : nil
        guard let intent, intent.finish(), let terminal = intent.noStoreTerminal() else { invoke.reject(message); return }
        invoke.resolve(["nativeNoStoreTerminal": terminal, "startError": message])
    }
    private func current(_ op: VpnOperation) -> Bool {
        operation === op && generation == op.generation && !op.completed
            && (op.startIntent?.allowsContinuation ?? true)
    }

    private func requireForeground() throws {
        if let failure = vpnForegroundFailure(appActive: UIApplication.shared.applicationState == .active,
            foregroundScene: UIApplication.shared.connectedScenes.contains(where: { $0.activationState == .foregroundActive })) {
            throw vpnError(failure)
        }
    }

    @objc func start(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(StartArgs.self)
            guard !args.configContent.isEmpty, !args.requestID.isEmpty else { throw vpnError("VPN configuration/request identity is empty") }
            guard args.legacyRecoveryDigest == nil || args.managedBootstrap == true else {
                throw vpnError("Legacy VPN recovery requires managed Start")
            }
            let configURL = try directory().appendingPathComponent("sing-box-config.json")
            DispatchQueue.main.async {
                guard let op = self.begin(invoke, kind: "start", requestID: args.requestID) else { return }
                op.legacyRecoveryDigest = args.legacyRecoveryDigest
                self.loadManagerForStart(op) { result in
                    guard self.current(op) else { return }
                    do {
                        let (manager, before) = try result.get()
                        op.manager = manager
                        guard before["active"] as? Bool != true,
                              manager.connection.status == .invalid || manager.connection.status == .disconnected else {
                            throw vpnError("A Polaris VPN session is already active. No new connection was started.")
                        }
                        let recoveryDigest = before["providerRecoveryDigest"] as? String
                        if let legacy = op.legacyRecoveryDigest {
                            guard recoveryDigest == legacy, before["legacyRecovery"] as? Bool == true else {
                                throw vpnError("The registered legacy VPN recovery is no longer eligible")
                            }
                        }
                        if recoveryDigest != nil, args.managedBootstrap != true {
                            throw vpnError("CleanupUnknown: Recovery requires managed Start")
                        }
                        if before["providerExitedWithoutStores"] as? Bool != true, recoveryDigest == nil,
                           let error = before["cleanupError"] as? String ?? before["lastError"] as? String { throw vpnError(error) }
                        let sessionID = UUID().uuidString
                        let digest = SHA256.hash(data: Data(args.configContent.utf8)).map { String(format: "%02x", $0) }.joined()
                        guard let configuration = manager.protocolConfiguration as? NETunnelProviderProtocol else { throw vpnError("Unexpected VPN protocol") }
                        let run: [String: Any] = ["sessionID": sessionID, "requestID": op.requestID, "configDigest": digest]
                        let existing = before["profileExists"] as? Bool == true
                        if !existing {
                            configuration.providerConfiguration = run
                            manager.protocolConfiguration = configuration
                        }
                        guard let anchor = configuration.providerConfiguration, vpnIdentityMatches(anchor, anchor) else {
                            throw vpnError("ReadyUnknown: The existing VPN profile has no stable identity")
                        }
                        op.identity = run
                        // Only the first permission sheet needs the App on screen.
                        if !existing { try self.requireForeground() }
                        // Config bytes are written only after the previous manager is inactive.
                        if args.managedBootstrap == true {
                            guard let source = args.expectedDirectorySourceIdentity, source.utf8.count == 40,
                                  source.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else {
                                throw vpnError("StartupFailed: Managed producer source identity is absent")
                            }
                            op.expectedDirectorySourceIdentity = source
                            op.managedConfig = args.configContent
                            op.managedMeasurementCapture = args.measurementCapture
                            op.ruleChecks = args.ruleChecks ?? []
                            op.ruleCheckEvents = args.ruleCheckEvents
                            op.managedActivationPending = true
                        } else {
                            try Data(args.configContent.utf8).write(to: configURL, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
                        }
                        let previousRun: [String: Any] = existing ? [
                            "sessionID": before["sessionId"] as? String ?? "",
                            "requestID": before["requestId"] as? String ?? "",
                            "configDigest": before["configDigest"] as? String ?? ""
                        ] : run
                        func commitIntent() throws {
                            let lock = try recoveryDigest.map { _ in try self.lockRecoverySubmission() }
                            defer { if let lock { Darwin.close(lock) } }
                            let previousStillCurrent: Bool
                            var legacyPreviousClaim: [String: Any]?
                            if let recoveryDigest {
                                let latest = try self.snapshot(manager, startOperation: op)
                                if op.legacyRecoveryDigest != nil { legacyPreviousClaim = latest["legacyPreviousClaim"] as? [String: Any] }
                                let preference = try self.readPreferenceIntent()
                                previousStillCurrent = latest["providerRecoveryDigest"] as? String == recoveryDigest &&
                                    (op.legacyRecoveryDigest == nil || latest["legacyRecovery"] as? Bool == true) &&
                                    vpnIdentityMatches(previousRun, self.runtimeIdentity(manager, preference: preference)) &&
                                    (latest["ownership"] as? String != "profileMatchedUnattested" ||
                                        preference?["recoveryStartFenced"] as? Bool == true)
                            } else if before["cleanupEvidence"] as? String == vpnLegacyFailedSaveProfileReusable {
                                previousStillCurrent = try self.snapshot(manager, startOperation: op)["cleanupEvidence"]
                                    as? String == vpnLegacyFailedSaveProfileReusable
                            } else {
                                previousStillCurrent = vpnIdentityMatches(previousRun, try self.readRuntimeIdentity(manager))
                            }
                            guard self.current(op), manager.isEnabled,
                                  manager.connection.status == .invalid || manager.connection.status == .disconnected,
                                  vpnIdentityMatches(anchor, (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration),
                                  previousStillCurrent else {
                                throw vpnError("ReadyUnknown: The saved VPN profile changed before start submission")
                            }
                            // A throwing OS submission can still take effect. From this
                            // atomic write forward, only the exact run can settle it.
                            var intent = vpnRunIntent(profile: anchor, run: run)
                            intent["predecessorReportDigest"] = recoveryDigest
                            if op.legacyRecoveryDigest != nil { intent["legacyRecovery"] = true }
                            intent["legacyPreviousClaim"] = legacyPreviousClaim
                            try self.writePreferenceIntent(intent)
                        }
                        func submit() {
                            do {
                                try commitIntent()
                                self.observe(op, wanted: .connected)
                                op.started = true
                                op.startIntent?.submitted(run)
                                self.submittedStart = op.startIntent
                                let options = vpnStartOptions(sessionID: sessionID, requestID: op.requestID, configDigest: digest,
                                    config: args.configContent, managed: args.managedBootstrap == true)
                                try manager.connection.startVPNTunnel(options: options)
                                if args.managedBootstrap == true { self.beginManagedActivation(op) }
                                self.check(op, wanted: .connected, allowInitialDisconnected: true)
                            } catch {
                                self.finish(op, error: error.localizedDescription.hasPrefix("ReadyUnknown:")
                                    ? error : vpnError(vpnStartFailure(error, stage: "start")))
                            }
                        }
                        if existing && manager.isEnabled { submit(); return }

                        // Only initial installation and re-enabling need OS preference writes.
                        manager.isEnabled = true
                        let previous = try self.readPreferenceIntent()
                        var pending: [String: Any] = ["requestID": op.requestID, "pending": true]
                        pending["previousPreferenceIntent"] = previous
                        try self.writePreferenceIntent(pending)
                        guard self.preferenceMutation.begin(op.requestID) else { throw vpnError("Another VPN preference write is pending") }
                        op.deadline?.cancel()
                        manager.saveToPreferences { error in
                            DispatchQueue.main.async {
                                self.statusManager = nil
                                if self.preferenceMutation.finish(op.requestID) {
                                    do {
                                        let saved = !existing && error == nil ? vpnRunIntent(profile: anchor, run: run, unsubmitted: true) : previous
                                        try self.finishPreferenceIntent(op.requestID, settled: saved)
                                    } catch {
                                        self.uncertainReason = "The VPN preference write returned, but its pending intent could not be reconciled: " + error.localizedDescription
                                        if self.current(op) { self.finish(op, error: error) }
                                        return // uncertainty must not activate a real VPN
                                    }
                                }
                                guard self.current(op) else { return }
                                if let error { self.finish(op, error: vpnError(vpnStartFailure(error, stage: "save"))); return }
                                self.armDeadline(op)
                                manager.loadFromPreferences { error in
                                    DispatchQueue.main.async {
                                        guard self.current(op) else { return }
                                        if let error { self.finish(op, error: vpnError(vpnStartFailure(error, stage: "reload"))); return }
                                        submit()
                                    }
                                }
                            }
                        }
                    } catch { self.finish(op, error: error) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func removeDisconnectedProfile(_ invoke: Invoke) {
        DispatchQueue.main.async {
            guard let op = self.begin(invoke, kind: "remove profile", requestID: freshVpnRequestID("remove")) else { return }
            self.loadManager(create: false) { result in
                guard self.current(op) else { return }
                do {
                    let manager = try result.get().manager
                    let preference = try self.readPreferenceIntent()
                    try self.requireForeground()
                    if let failure = self.pendingPreferenceFailure(preference) {
                        guard let settled = vpnReconciledRemovalIntent(preference, profileAbsent: manager == nil)
                        else { throw vpnError(failure) }
                        try self.writePreferenceIntent(settled)
                    }
                    guard let manager else {
                        self.finish(op, snapshot: ["profileExists": false]); return
                    }
                    let status = manager.connection.status
                    guard status == .disconnected || (status == .invalid && !manager.isEnabled) else {
                        throw vpnError("Disconnect Polaris in iOS Settings before removing its VPN profile.")
                    }
                    var intent: [String: Any] = ["requestID": op.requestID, "pending": true, "operation": "remove"]
                    intent["previousPreferenceIntent"] = preference
                    try self.writePreferenceIntent(intent)
                    guard self.preferenceMutation.begin(op.requestID) else { throw vpnError("Another VPN preference write is pending") }
                    manager.removeFromPreferences { error in
                        DispatchQueue.main.async {
                            self.statusManager = nil
                            // A late terminal can reconcile its own intent, but cannot
                            // publish success or release a newer write.
                            func complete(_ profileExists: Result<Bool, Error>) {
                                let terminal = self.preferenceMutation.reconcileRemoval(op.requestID, profileExists: profileExists) { absent in
                                    guard let settled = vpnReconciledRemovalIntent(try self.readPreferenceIntent(),
                                        expectedRequestID: op.requestID, profileAbsent: absent) else {
                                        throw vpnError("The VPN removal has no matching preference intent.")
                                    }
                                    try self.writePreferenceIntent(settled)
                                }
                                switch terminal {
                                case .success?: self.finish(op, snapshot: ["profileExists": false])
                                case .failure(let error)?: self.finish(op, error: error)
                                case nil: break
                                }
                            }
                            if let error { complete(.failure(error)); return }
                            self.loadManager(create: false) { readback in
                                complete(readback.map { $0.manager != nil })
                            }
                        }
                    }
                } catch { self.finish(op, error: error) }
            }
        }
    }

    @objc func stop(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(StopArgs.self)
            guard !args.requestID.isEmpty, !args.observationNonce.isEmpty else { throw vpnError("Stop observation identity is empty") }
            DispatchQueue.main.async {
                guard let op = self.begin(invoke, kind: "stop", requestID: args.requestID) else { return }
                op.stopArgs = args
                self.loadManager(create: false) { result in
                    guard self.current(op) else { return }
                    do {
                        guard let manager = try result.get().manager else {
                            guard args.expectedStartRequestID == nil else { throw vpnError("CleanupUnknown: The original start manager is unavailable") }
                            self.finish(op, snapshot: try self.snapshot(nil)); return
                        }
                        op.manager = manager
                        guard let values = try self.readRuntimeIdentity(manager),
                              args.expectedStartRequestID == nil || values["requestID"] as? String == args.expectedStartRequestID,
                              args.expectedSessionID == nil || values["sessionID"] as? String == args.expectedSessionID,
                              args.expectedConfigDigest == nil || values["configDigest"] as? String == args.expectedConfigDigest
                        else { throw vpnError("CleanupUnknown: Stop addresses a different original start session") }
                        op.identity = values
                        let status = manager.connection.status
                        if args.expectedStartRequestID != nil,
                           let preference = try self.readPreferenceIntent(), preference["predecessorReportDigest"] is String {
                            let hasStopPredecessor = try self.readLifecycleReport()?.document["stopSourceGeneration"] != nil
                            if preference["legacyRecovery"] as? Bool == true || hasStopPredecessor,
                               (try? self.fenceSubmittedRecovery(manager, run: values, forRetry: false)) == true {
                                self.finish(op, error: vpnError("The restart request was cancelled before construction"))
                                return
                            }
                        }
                        if status == .invalid || status == .disconnected {
                            if args.stopOnly == true { self.finishOrdinaryStop(op); return }
                            // No new native stop was submitted. Preserve the prior durable
                            // request/report identity rather than poisoning it with this nonce.
                            let prior = try self.snapshot(manager, includeHostUncertainty: false)
                            var hostSession = self.uncertainSession
                            var hostReason = self.uncertainReason
                            guard vpnRecoverRepeatedStop(evidence: prior,
                                expectedGeneration: args.expectedExtensionGeneration,
                                uncertainSession: &hostSession, uncertainReason: &hostReason)
                            else { throw vpnError("CleanupUnknown: The disconnected session has no matching completed Stop") }
                            self.uncertainSession = hostSession
                            self.uncertainReason = hostReason
                            self.finish(op, snapshot: prior)
                            return
                        }
                        try self.writeStopIntent(op)
                        self.prepareStop(op)
                    } catch {
                        if op.identity?["sessionID"] is String {
                            self.recordStopUncertainty(op, reason: error.localizedDescription)
                        }
                        self.finish(op, error: error)
                    }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func revokePendingStart(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(RevokeArgs.self)
            guard !args.expectedStartRequestID.isEmpty, !args.stopRequestID.isEmpty else {
                throw vpnError("VPN revocation request identity is empty")
            }
            DispatchQueue.main.async {
                let pending = self.operation.flatMap { $0.kind == "start" && $0.requestID == args.expectedStartRequestID ? $0 : nil }
                let submitted = self.submittedStart.flatMap { $0.requestID == args.expectedStartRequestID ? $0 : nil }
                self.startAdmission.revoke(args.expectedStartRequestID, pending: pending?.startIntent ?? submitted)
                if let op = pending {
                    if op.started {
                        self.uncertainSession = op.identity?["sessionID"] as? String
                        self.uncertainReason = "The start request was revoked; submitted system work and cleanup remain unknown."
                    }
                    // Complete the old invoke exactly once. Save callbacks still
                    // reconcile their own durable preference intent before returning.
                    self.finish(op, error: vpnError("StartCancelled: The user stopped this VPN start request"))
                    self.generation += 1
                }
                // A ready callback can win after Rust captured this exact request
                // but before revoke reached the main queue. Retain its submitted
                // intent so that race still closes only the addressed session.
                if let submitted {
                    self.uncertainSession = submitted.submittedIdentity?["sessionID"] as? String
                    self.uncertainReason = "The submitted start was revoked; extension cleanup remains unknown."
                    self.stopSubmittedStart(submitted, stopRequestID: args.stopRequestID)
                }
                invoke.resolve(["revoked": true, "cleanupEvidence": "CleanupUnknown"])
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    /// Re-load the addressed profile at the point of stop. Neither a stale
    /// manager nor a late revocation/deadline may stop a successor session.
    private func stopSubmittedStart(_ intent: VpnStartIntent, stopRequestID: String, automaticFailure: Bool = false) {
        self.loadManager(create: false) { result in
            do {
                guard let manager = try result.get().manager else { return }
                let preference = try self.readPreferenceIntent()
                guard let values = self.runtimeIdentity(manager, preference: preference), intent.mayStop(values) else { return }
                if preference?["predecessorReportDigest"] is String {
                    let hasStopPredecessor = try self.readLifecycleReport()?.document["stopSourceGeneration"] != nil
                    if automaticFailure || preference?["legacyRecovery"] as? Bool == true || hasStopPredecessor {
                        if (try? self.fenceSubmittedRecovery(manager, run: values, forRetry: false)) == true { return }
                        guard intent.mayStop(try self.readRuntimeIdentity(manager)) else { return }
                    }
                }
                try self.writeStopIntent(values: values, requestID: stopRequestID)
                if let session = manager.connection as? NETunnelProviderSession {
                    var message = values
                    message["command"] = "prepareStop"; message["stopRequestID"] = stopRequestID
                    // This records the same stop intent in the extension when reachable.
                    try? session.sendProviderMessage(JSONSerialization.data(withJSONObject: message)) { _ in }
                }
                // No deferred callback may issue this transition against B.
                guard intent.mayStop(try self.readRuntimeIdentity(manager)) else { return }
                manager.connection.stopVPNTunnel()
            } catch {
                self.uncertainSession = intent.submittedIdentity?["sessionID"] as? String
                self.uncertainReason = "The revoked start could not be reconciled: " + error.localizedDescription
            }
        }
    }

    private func beginManagedActivation(_ op: VpnOperation) {
        guard current(op), let manager = op.manager, let identity = op.identity,
              let session = manager.connection as? NETunnelProviderSession,
              let expectedSource = op.expectedDirectorySourceIdentity else { return }
        let nonce = freshVpnRequestID("g4-bootstrap")
        var query = identity; query["command"] = "bootstrapCapability"; query["observationNonce"] = nonce
        func fail(_ message: String) {
            guard self.current(op) else { return }
            self.uncertainSession = identity["sessionID"] as? String
            self.uncertainReason = message
            if let intent = op.startIntent {
                self.stopSubmittedStart(intent, stopRequestID: freshVpnRequestID("g4-bootstrap-failed"), automaticFailure: true)
            }
            self.finish(op, error: vpnError(message), noStoreEligible: false)
        }
        func activate(_ generation: NSNumber, _ ownerNonce: String) {
            // Recheck the actual saved manager immediately before disclosing config.
            self.loadManager(create: false) { result in
                guard self.current(op), op.managedActivationPending else { return }
                do {
                    guard let identity = op.identity, let current = try result.get().manager,
                          current.connection.status == .connecting || current.connection.status == .connected,
                          vpnIdentityMatches(identity, try self.readRuntimeIdentity(current)),
                          let actualSession = current.connection as? NETunnelProviderSession,
                          let config = op.managedConfig else { throw vpnError("Managed activation owner changed") }
                    if let recovery = op.failedStopRecovery,
                       try !recovery.permitsActivation(in: self.directory(), preference: self.readPreferenceIntent(), run: identity) {
                        throw vpnError("The verified predecessor Stop changed before managed activation")
                    }
                    let activationNonce = freshVpnRequestID("g4-activate")
                    var activation = identity
                    activation["command"] = "activateManaged"
                    activation["observationNonce"] = activationNonce
                    activation["extensionGeneration"] = generation
                    activation["ownerNonce"] = ownerNonce
                    activation["sourceIdentity"] = expectedSource
                    activation["configContent"] = config
                    activation["measurementCapture"] = op.managedMeasurementCapture
                    op.managedActivationGeneration = generation.uint64Value
                    try actualSession.sendProviderMessage(JSONSerialization.data(withJSONObject: activation)) { data in
                        DispatchQueue.main.async {
                            guard self.current(op), op.managedActivationPending else { return }
                            guard let data, let observed = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                                fail("StartupFailed: Managed activation did not return the original owner terminal"); return
                            }
                            if let error = vpnFailedActivationRuleSourceError(identity: identity, observation: observed,
                                nonce: activationNonce, generation: generation.uint64Value) {
                                fail(error); return
                            }
                            guard vpnLiveEvidence(profileIdentity: identity, expectedIdentity: identity,
                                    observation: observed, nonce: activationNonce, expectedGeneration: generation.uint64Value) != nil else {
                                fail("StartupFailed: Managed activation did not return the original owner terminal"); return
                            }
                            op.managedConfig = nil
                            op.managedMeasurementCapture = nil
                            op.managedActivationPending = false
                            self.check(op, wanted: .connected, allowInitialDisconnected: true)
                        }
                    }
                } catch { fail("StartupFailed: " + error.localizedDescription) }
            }
        }
        // Same session and request, new config digest. From the intent rewrite
        // on, a lost provider answer leaves this run uncertain, never accepted.
        func rebind(_ config: String, _ capture: String?, _ invoke: Invoke, _ generation: NSNumber, _ ownerNonce: String) {
            let digest = SHA256.hash(data: Data(config.utf8)).map { String(format: "%02x", $0) }.joined()
            guard let old = op.identity, old["configDigest"] as? String != digest else {
                invoke.reject("StartCancelled: The preflight rebind does not change the VPN configuration")
                activate(generation, ownerNonce); return
            }
            var next = old; next["configDigest"] = digest
            do {
                let lock = try self.lockRecoverySubmission()
                defer { Darwin.close(lock) }
                guard var intent = try self.readPreferenceIntent(), vpnPreferencePending(intent) == false,
                      intent["requestID"] as? String == old["requestID"] as? String, intent["unsubmittedIdentity"] == nil,
                      vpnIdentityMatches(old, intent["runIdentity"] as? [String: Any]) else {
                    throw vpnError("The VPN start intent is no longer this run")
                }
                intent["runIdentity"] = next
                try self.writePreferenceIntent(intent)
                // As at submission: a failed start stops the run the intent now names.
                op.startIntent?.submitted(next)
            } catch {
                invoke.reject("StartCancelled: " + error.localizedDescription)
                activate(generation, ownerNonce); return
            }
            let rebindNonce = freshVpnRequestID("g4-rebind")
            var message = old
            message["command"] = "rebindManaged"
            message["observationNonce"] = rebindNonce
            message["extensionGeneration"] = generation
            message["ownerNonce"] = ownerNonce
            message["rebindConfigDigest"] = digest
            func lost() {
                invoke.reject("ReadyUnknown: The provider did not confirm the preflight rebind")
                fail("ReadyUnknown: The provider did not confirm the preflight rebind")
            }
            do {
                try session.sendProviderMessage(JSONSerialization.data(withJSONObject: message)) { data in
                    DispatchQueue.main.async {
                        guard self.current(op), op.managedActivationPending else {
                            invoke.reject("StartCancelled: The VPN start ended during the preflight rebind"); return
                        }
                        guard let data, let observed = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                              observed["observationNonce"] as? String == rebindNonce,
                              let report = observed["report"] as? [String: Any], report["lifecycle"] as? String == "starting",
                              (report["generation"] as? NSNumber)?.uint64Value == generation.uint64Value,
                              vpnIdentityMatches(next, report["identity"] as? [String: Any]) else { lost(); return }
                        op.identity = next
                        op.managedConfig = config
                        op.managedMeasurementCapture = capture
                        invoke.resolve()
                        activate(generation, ownerNonce)
                    }
                }
            } catch { lost() }
        }
        // Per-source checks run in the waiting provider. Only a decisive
        // rejection reaches the host; anything else activates unchanged.
        func preflight(_ generation: NSNumber, _ ownerNonce: String) {
            guard !op.ruleChecks.isEmpty, let events = op.ruleCheckEvents else { activate(generation, ownerNonce); return }
            let checks = op.ruleChecks
            op.preflightPending = true
            op.preflightContinuation = { answer in
                op.preflightPending = false
                op.rebindAwaited = false
                guard let answer else { activate(generation, ownerNonce); return }
                rebind(answer.config, answer.capture, answer.invoke, generation, ownerNonce)
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + vpnRulePreflightSeconds) {
                guard self.current(op), op.preflightPending else { return }
                op.preflightContinuation(nil)
            }
            let checkNonce = freshVpnRequestID("g4-rule-check")
            var message = identity
            message["command"] = "preflightRuleChecks"
            message["observationNonce"] = checkNonce
            message["extensionGeneration"] = generation
            message["ownerNonce"] = ownerNonce
            message["ruleChecks"] = checks
            do {
                try session.sendProviderMessage(JSONSerialization.data(withJSONObject: message)) { data in
                    DispatchQueue.main.async {
                        guard self.current(op), op.preflightPending, !op.rebindAwaited else { return }
                        let results = data.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
                            .flatMap { $0["observationNonce"] as? String == checkNonce ? $0["results"] as? [[String: String]] : nil }?
                            .compactMap { row in row["validation"].map { RuleCheckResult(validation: $0, validationError: row["validationError"] ?? "") } }
                        guard let results, results.count == checks.count,
                              results.contains(where: { $0.validation == "Rejected" }), (try? events.send(results)) != nil else {
                            op.preflightContinuation(nil); return
                        }
                        op.rebindAwaited = true
                    }
                }
            } catch { op.preflightContinuation(nil) }
        }
        func poll(_ attempts: Int) {
            guard self.current(op), op.managedActivationPending else { return }
            guard attempts < 40 else { fail("StartupFailed: Original provider did not prove the managed directory ABI/source"); return }
            do {
                try session.sendProviderMessage(JSONSerialization.data(withJSONObject: query)) { data in
                    DispatchQueue.main.async {
                        guard self.current(op), op.managedActivationPending else { return }
                        guard let data, let observation = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                            DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { poll(attempts + 1) }; return
                        }
                        do {
                            let root = try self.directory().path
                            guard let proof = vpnManagedBootstrapCapability(observation: observation, expectedIdentity: identity,
                                nonce: nonce, expectedSource: expectedSource, root: root),
                                let generation = proof["extensionGeneration"] as? NSNumber,
                                let ownerNonce = proof["ownerNonce"] as? String else {
                                fail("StartupFailed: Original provider capability/source binding differs"); return
                            }
                            preflight(generation, ownerNonce)
                        } catch { fail("StartupFailed: " + error.localizedDescription) }
                    }
                }
            } catch { fail("StartupFailed: Managed bootstrap IPC failed: " + error.localizedDescription) }
        }
        poll(0)
    }

    /// The host's one answer to a preflight rejection of this pending start:
    /// a new configuration to rebind before activation, or none.
    @objc func rebindStart(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(RebindStartArgs.self)
            DispatchQueue.main.async {
                guard let op = self.operation, self.current(op), op.kind == "start", op.requestID == args.requestID,
                      op.managedActivationPending, op.preflightPending, op.rebindAwaited else {
                    invoke.reject("StartCancelled: The VPN start no longer awaits a preflight answer"); return
                }
                guard let config = args.configContent else {
                    invoke.resolve()
                    op.preflightContinuation(nil); return
                }
                guard !config.isEmpty else {
                    invoke.reject("StartCancelled: The preflight rebind configuration is empty")
                    op.preflightContinuation(nil); return
                }
                op.preflightContinuation((config, args.measurementCapture, invoke))
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func observeSession(_ invoke: Invoke) {
        useBoundSession(invoke, updateRoutes: false)
    }

    @objc func applyTailnetRouteExclusions(_ invoke: Invoke) {
        useBoundSession(invoke, updateRoutes: true)
    }

    private func useBoundSession(_ invoke: Invoke, updateRoutes: Bool) {
        do {
            let args = try invoke.parseArgs(ObserveArgs.self)
            guard args.extensionGeneration > 0, !args.observationNonce.isEmpty,
                  (args.routeExclusions != nil) == updateRoutes,
                  vpnIdentityMatches(args.identity, args.identity) else { throw vpnError("ReadyUnknown: Session observation binding is empty") }
            DispatchQueue.main.async {
                var completed = false
                let dispatchFailed = { (message: String) in
                    if updateRoutes {
                        invoke.resolve(["observationNonce": args.observationNonce, "routeOutcome": "notSubmitted"])
                    } else { invoke.reject(message) }
                }
                let deadline = DispatchWorkItem {
                    guard !completed else { return }; completed = true
                    dispatchFailed("ReadyUnknown: Loading the bound VPN profile timed out")
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: deadline)
                self.loadManager(create: false) { result in
                    guard !completed else { return }; completed = true; deadline.cancel()
                    do {
                        guard let manager = try result.get().manager else { throw vpnError("ReadyUnknown: VPN profile is unavailable") }
                        if updateRoutes {
                            guard self.operation == nil,
                                  self.submittedStart == nil || (self.submittedStart?.requestID == args.requestID && self.submittedStart?.revoked == false),
                                  try vpnRecoveryStopsClear(in: self.groupDirectory(), for: [args.identity]) else {
                                throw vpnError("ReadyUnknown: A VPN operation precludes a route update")
                            }
                        }
                        self.readLiveSession(manager, expectedIdentity: args.identity,
                            nonce: args.observationNonce, expectedGeneration: args.extensionGeneration,
                            includeWriterScope: true,
                            routeExclusions: args.routeExclusions) { result in
                            switch result {
                            case .success(var snapshot):
                                var reply: [String: Any] = ["observationNonce": args.observationNonce]
                                reply["routeOutcome"] = snapshot.removeValue(forKey: "routeOutcome")
                                if reply["routeOutcome"] as? String != "notSubmitted" { reply["snapshot"] = snapshot }
                                invoke.resolve(reply)
                            case .failure(let error): invoke.reject(error.localizedDescription)
                            }
                        }
                    } catch { dispatchFailed(error.localizedDescription) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    // This separate adapter permits an observed generation advance, never a
    // different identity. Rust must validate the complete original-run custody
    // extension before replacing its existing ReadySessionReceipt.
    @objc func observeReloadSession(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(ObserveArgs.self)
            guard args.extensionGeneration > 0, !args.observationNonce.isEmpty,
                  vpnIdentityMatches(args.identity, args.identity) else { throw vpnError("ReadyUnknown: Session observation binding is empty") }
            DispatchQueue.main.async {
                var completed = false
                let deadline = DispatchWorkItem {
                    guard !completed else { return }; completed = true
                    invoke.reject("ReadyUnknown: Loading the bound VPN profile timed out")
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: deadline)
                self.loadManager(create: false) { result in
                    guard !completed else { return }; completed = true; deadline.cancel()
                    do {
                        guard let manager = try result.get().manager else { throw vpnError("ReadyUnknown: VPN profile is unavailable") }
                        self.readLiveSession(manager, expectedIdentity: args.identity,
                            nonce: args.observationNonce, includeWriterScope: true) { result in
                            switch result {
                            case .success(let snapshot):
                                guard let generation = snapshot["extensionGeneration"] as? NSNumber,
                                      generation.uint64Value >= args.extensionGeneration else {
                                    invoke.reject("ReadyUnknown: Reload observation regressed its original generation"); return
                                }
                                invoke.resolve(["observationNonce": args.observationNonce, "snapshot": snapshot])
                            case .failure(let error): invoke.reject(error.localizedDescription)
                            }
                        }
                    } catch { invoke.reject(error.localizedDescription) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    /// Cold hosts may observe an existing actual provider, never create a profile
    /// or recreate a local MainBirthToken from its saved status file.
    @objc func observeCurrentSession(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(CurrentObserveArgs.self)
            guard !args.observationNonce.isEmpty else { throw vpnError("ReadyUnknown: Observation nonce is empty") }
            DispatchQueue.main.async {
                self.loadManager(create: false) { result in
                    do {
                        guard self.operation == nil, let manager = try result.get().manager,
                              let identity = try self.readRuntimeIdentity(manager),
                              vpnIdentityMatches(identity, identity) else { throw vpnError("ReadyUnknown: No current original manager") }
                        guard try vpnRecoveryStopsClear(in: self.groupDirectory(), for: [identity]) else {
                            throw vpnError("ReadyUnknown: A Stop is already pending for this VPN session")
                        }
                        self.readLiveSession(manager, expectedIdentity: identity, nonce: args.observationNonce,
                            forColdAdoption: true, includeMeasurement: args.includeMeasurement == true,
                            includeNetworkCanary: args.includeNetworkCanary == true,
                            includeWriterScope: args.includeMeasurement != true) { result in
                            switch result {
                            case .success(var snapshot):
                                var response: [String: Any] = ["observationNonce": args.observationNonce]
                                response["measurement"] = snapshot.removeValue(forKey: "measurement")
                                response["snapshot"] = snapshot
                                invoke.resolve(response)
                            case .failure(let error): invoke.reject(error.localizedDescription)
                            }
                        }
                    } catch { invoke.reject(error.localizedDescription) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    @objc func observeTrafficHistory(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(TrafficHistoryArgs.self)
            guard let owner = VpnLegacyRecoveryBinding.Identity(args.identity),
                  !args.observationNonce.isEmpty, args.extensionGeneration > 0 else {
                throw vpnError("Traffic history has no current observation identity")
            }
            DispatchQueue.main.async {
                guard self.operation == nil, !self.preferenceMutation.pending else {
                    invoke.reject("A VPN operation is in progress"); return
                }
                var completed = false
                let deadline = DispatchWorkItem {
                    guard !completed else { return }
                    completed = true
                    invoke.reject("Reading VPN traffic history timed out")
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + 3, execute: deadline)
                func finish(_ result: Result<[String: Any], Error>) {
                    guard !completed else { return }
                    completed = true
                    deadline.cancel()
                    switch result {
                    case .success(let reply): invoke.resolve(reply)
                    case .failure(let error): invoke.reject(error.localizedDescription)
                    }
                }
                if let cached = self.trafficReadManager, cached.owner == owner, cached.generation == args.extensionGeneration,
                   cached.manager.connection.status == .connected {
                    self.readTrafficHistory(cached.manager, args: args, completion: finish)
                    return
                }
                self.trafficReadManager = nil
                self.loadManager(create: false) { result in
                    guard !completed else { return }
                    do {
                        let preference = try self.readPreferenceIntent()
                        guard self.operation == nil, self.pendingPreferenceFailure(preference) == nil,
                              let manager = try result.get().manager, manager.isEnabled,
                              manager.connection.status == .connected,
                              vpnIdentityMatches(args.identity, self.runtimeIdentity(manager, preference: preference)),
                              try vpnRecoveryStopsClear(in: self.groupDirectory(), for: [args.identity])
                        else { throw vpnError("The original VPN is not available for traffic history") }
                        self.trafficReadManager = (manager, owner, args.extensionGeneration)
                        self.readTrafficHistory(manager, args: args, completion: finish)
                    } catch { finish(.failure(error)) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    private func readTrafficHistory(_ manager: NETunnelProviderManager, args: TrafficHistoryArgs,
                                    completion: @escaping (Result<[String: Any], Error>) -> Void) {
        guard let session = manager.connection as? NETunnelProviderSession else {
            completion(.failure(vpnError("The original VPN traffic history session is unavailable"))); return
        }
        var message = vpnObservationMessage(identity: args.identity, nonce: args.observationNonce,
                                            expectedGeneration: args.extensionGeneration)
        message["command"] = "observeTrafficHistory"
        if let after = args.after {
            message["after"] = ["sourceEpoch": after.sourceEpoch, "sequence": after.sequence] as [String: Any]
        }
        do {
            try session.sendProviderMessage(JSONSerialization.data(withJSONObject: message)) { data in
                DispatchQueue.main.async {
                    guard self.operation == nil, !self.preferenceMutation.pending,
                          self.trafficReadManager?.manager === manager, manager.connection.status == .connected,
                          let data, data.count <= 32_768,
                          let reply = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
                    else { completion(.failure(vpnError("The original VPN did not report a matching traffic history"))); return }
                    completion(.success(reply))
                }
            }
        } catch {
            completion(.failure(error))
        }
    }

    /// A fresh provider response replaces file evidence for ordinary readiness.
    /// Re-check both the loaded profile and its NE status after the response.
    private func readLiveSession(_ manager: NETunnelProviderManager, expectedIdentity: [String: Any],
                                 nonce: String, expectedGeneration: UInt64? = nil, forColdAdoption: Bool = false,
                                 includeMeasurement: Bool = false, includeNetworkCanary: Bool = false,
                                 includeWriterScope: Bool = false,
                                 routeExclusions: String? = nil,
                                 completion: @escaping (Result<[String: Any], Error>) -> Void) {
        let values = try? readRuntimeIdentity(manager)
        guard manager.connection.status == .connected, vpnIdentityMatches(expectedIdentity, values),
              let session = manager.connection as? NETunnelProviderSession else {
            if routeExclusions != nil { completion(.success(["routeOutcome": "notSubmitted"])) }
            else { completion(.failure(vpnError("ReadyUnknown: The current system VPN does not match the bound session"))) }
            return
        }
        var completed = false
        let finish: (Result<[String: Any], Error>) -> Void = { result in
            guard !completed else { return }; completed = true; completion(result)
        }
        let deadline = DispatchWorkItem { finish(.failure(vpnError("ReadyUnknown: Bound extension observation timed out"))) }
        DispatchQueue.main.asyncAfter(deadline: .now() + (routeExclusions == nil ? 8 : 55), execute: deadline)
        var message = vpnObservationMessage(identity: expectedIdentity, nonce: nonce, expectedGeneration: expectedGeneration)
        if includeMeasurement { message["includeMeasurement"] = true }
        if includeMeasurement && includeNetworkCanary { message["includeNetworkCanary"] = true }
        if includeWriterScope { message["includeWriterScope"] = true }
        if let routeExclusions {
            message["command"] = "applyTailnetRouteExclusions"
            message["routeExclusions"] = routeExclusions
        }
        do {
            try session.sendProviderMessage(JSONSerialization.data(withJSONObject: message)) { data in
                DispatchQueue.main.async {
                    guard !completed else { return }
                    do {
                        guard let data,
                              let observation = try JSONSerialization.jsonObject(with: data) as? [String: Any],
                              let evidence = vpnLiveEvidence(
                                profileIdentity: values,
                                expectedIdentity: expectedIdentity, observation: observation, nonce: nonce,
                                expectedGeneration: expectedGeneration, forColdAdoption: forColdAdoption || routeExclusions != nil) else {
                            throw vpnError("ReadyUnknown: Extension observation changed or reported an uncertain session")
                        }
                        // The saved profile can change while a provider response is
                        // in flight. Load its current manager again before granting.
                        self.loadManager(create: false) { result in
                            guard !completed else { return }
                            do {
                                guard let currentManager = try result.get().manager,
                                      currentManager.connection.status == .connected,
                                      vpnIdentityMatches(expectedIdentity, try self.readRuntimeIdentity(currentManager)),
                                      self.operation == nil || self.operation?.requestID == (expectedIdentity["requestID"] as? String),
                                      self.submittedStart.map({ $0.requestID == (expectedIdentity["requestID"] as? String)
                                        ? !$0.revoked : forColdAdoption }) ?? true,
                                      self.uncertainReason == nil || (self.uncertainSession != nil && self.uncertainSession != (expectedIdentity["sessionID"] as? String)),
                                      self.pendingPreferenceFailure(try self.readPreferenceIntent()) == nil else {
                                    throw vpnError("ReadyUnknown: The current VPN manager changed during observation")
                                }
                                if (forColdAdoption || routeExclusions != nil),
                                   try !vpnRecoveryStopsClear(in: self.groupDirectory(), for: [expectedIdentity]) {
                                    throw vpnError("ReadyUnknown: A Stop started during the VPN observation")
                                }
                                // Adopting a live run started elsewhere ends this App's own Start.
                                if self.submittedStart?.requestID != (expectedIdentity["requestID"] as? String) { self.submittedStart = nil }
                                var snapshot: [String: Any] = ["status": currentManager.connection.status.rawValue,
                                    "running": true, "active": true, "profileExists": true]
                                snapshot.merge(evidence) { _, fresh in fresh }
                                if includeMeasurement {
                                    guard let measurement = observation["measurement"] as? [String: Any],
                                          let generation = evidence["extensionGeneration"] as? NSNumber,
                                          measurement["generation"] as? NSNumber == generation else {
                                        throw vpnError("ReadyUnknown: The active VPN did not attest its measurement configuration")
                                    }
                                    snapshot["measurement"] = measurement
                                }
                                if routeExclusions != nil {
                                    guard let outcome = observation["routeOutcome"] as? String,
                                          outcome == "applied" || outcome == "retained" else {
                                        throw vpnError("ReadyUnknown: The active VPN did not attest the route outcome")
                                    }
                                    snapshot["routeOutcome"] = outcome
                                }
                                deadline.cancel(); finish(.success(snapshot))
                            } catch { deadline.cancel(); finish(.failure(vpnError("ReadyUnknown: " + error.localizedDescription))) }
                        }
                    } catch { deadline.cancel(); finish(.failure(vpnError("ReadyUnknown: " + error.localizedDescription))) }
                }
            }
        } catch { deadline.cancel(); finish(.failure(vpnError("ReadyUnknown: " + error.localizedDescription))) }
    }

    @objc func tlsFingerprintCapabilities(_ invoke: Invoke) {
        DispatchQueue.main.async {
            var completed = false
            let finish: (Data?) -> Void = { data in
                guard !completed else { return }; completed = true
                guard let data = data, data.count <= 131072,
                      let reply = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                      (reply["document"] is String || reply["document"] is NSNull), reply["binarySha256"] is String
                else { invoke.reject("Loaded PacketTunnel TLS capabilities unavailable"); return }
                invoke.resolve(reply)
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 4) { finish(nil) }
            self.loadManager(create: false) { result in
                guard !completed else { return }
                do {
                    guard let manager = try result.get().manager,
                          manager.connection.status == .connected,
                          let session = manager.connection as? NETunnelProviderSession
                    else { finish(nil); return }
                    try session.sendProviderMessage(Data("tls-fingerprints".utf8)) { data in
                        DispatchQueue.main.async { finish(data) }
                    }
                } catch { finish(nil) }
            }
        }
    }

    /// Explicit Start must fence delayed delivery before preparing shared rules.
    @objc func fenceUnpublishedRecovery(_ invoke: Invoke) {
        do {
            let args = try invoke.parseArgs(RecoveryFenceArgs.self)
            if args.legacyRecovery == true { self.prepareLegacyRecovery(invoke, args: args); return }
            DispatchQueue.main.async {
                self.loadManager(create: false) { result in
                    do {
                        guard let manager = try result.get().manager,
                              try self.fenceSubmittedRecovery(manager, run: args.identity, forRetry: true) else {
                            throw vpnError("ReadyUnknown: The previous recovery request changed or may already have started")
                        }
                        invoke.resolve(["fenced": true])
                    } catch { invoke.reject(error.localizedDescription) }
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    /// Only the explicit profile recovery action can create or read this record.
    private func prepareLegacyRecovery(_ invoke: Invoke, args: RecoveryFenceArgs) {
        DispatchQueue.main.async {
            guard let op = self.begin(invoke, kind: "prepare legacy VPN recovery", requestID: freshVpnRequestID("legacy")) else { return }
            op.deadline?.cancel()
            let expires = DispatchTime.now() + 10
            let deadline = DispatchWorkItem {
                self.finish(op, error: vpnError("Reading the legacy VPN profile timed out"))
            }
            op.deadline = deadline
            DispatchQueue.main.asyncAfter(deadline: expires, execute: deadline)
            self.loadManager(create: false) { result in
                guard self.current(op) else { return }
                do {
                    try self.requireForeground()
                    guard let manager = try result.get().manager, manager.connection.status == .disconnected else {
                        throw vpnError("No disconnected legacy Polaris VPN profile is available")
                    }
                    let lock = try self.lockRecoverySubmission()
                    defer { Darwin.close(lock) }
                    guard let preference = try self.readPreferenceIntent(),
                          let candidate = try self.legacyRecoveryCandidate(manager, preference: preference, fencingSession: args.sessionID),
                          vpnIdentityMatches(args.identity, candidate.current.fields) else {
                        throw vpnError("This VPN profile does not qualify for legacy recovery")
                    }
                    try self.requireForeground()
                    guard DispatchTime.now() < expires, manager.connection.status == .disconnected else {
                        throw vpnError("The legacy VPN recovery request is no longer current")
                    }
                    if let original = candidate.original,
                       args.localRequestID == nil, candidate.originalIsCurrent,
                       candidate.proof?.binding != original, candidate.proof?.claim == nil {
                        try VpnLegacyRecoveryStore.arm(original, replacing: candidate.proof != nil)
                        self.finish(op, snapshot: ["state": "armed"])
                        return
                    }
                    let fencedRequestID = candidate.originalIsCurrent ? nil : candidate.current.requestID
                    guard let proof = candidate.proof, candidate.proofMatches,
                          args.localRequestID == nil || args.localRequestID == fencedRequestID else {
                        throw vpnError("The prior legacy VPN recovery record is unavailable")
                    }
                    guard proof.permits(proof.binding, tick: VpnLegacyRecoveryStore.tick()) else {
                        self.finish(op, snapshot: ["state": "exitUnproven"])
                        return
                    }
                    if !candidate.originalIsCurrent {
                        try self.fenceRecoveryIntent(preference)
                        if self.uncertainSession == candidate.current.sessionID {
                            self.uncertainSession = nil; self.uncertainReason = nil
                        }
                    }
                    var result = ["state": "ready", "reportDigest": candidate.reportDigest]
                    result["fencedRequestID"] = fencedRequestID
                    self.finish(op, snapshot: result)
                } catch { self.finish(op, error: error) }
            }
        }
    }

    private func legacyRecoveryCandidate(_ manager: NETunnelProviderManager, preference: [String: Any],
                                         fencingSession: String? = nil) throws
        -> (original: VpnLegacyRecoveryBinding?, originalIsCurrent: Bool, reportDigest: String,
            proof: VpnLegacyRecoveryProof?, proofMatches: Bool, current: VpnLegacyRecoveryBinding.Identity)? {
        guard manager.isEnabled,
              manager.connection.status == .disconnected || (fencingSession != nil &&
                  (manager.connection.status == .connecting || manager.connection.status == .disconnecting)),
              !preferenceMutation.pending, uncertainReason == nil || (fencingSession != nil && uncertainSession == fencingSession),
              preference["unsubmittedIdentity"] == nil,
              let profile = (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration,
              let profileIdentity = VpnLegacyRecoveryBinding.Identity(profile),
              let run = runtimeIdentity(manager, preference: preference), let current = VpnLegacyRecoveryBinding.Identity(run),
              let saved = try readLifecycleReport(), let reportedFields = saved.document["identity"] as? [String: Any],
              let reported = VpnLegacyRecoveryBinding.Identity(reportedFields) else { return nil }
        let digest = SHA256.hash(data: saved.bytes).map { String(format: "%02x", $0) }.joined()
        let original = VpnLegacyRecoveryBinding(profile: profile, predecessor: reportedFields, report: saved.document, digest: digest)
        let originalIsCurrent = original != nil && current == reported
        if originalIsCurrent {
            guard current == profileIdentity, Set(preference.keys) == ["requestID", "pending"] else { return nil }
        } else {
            guard preference["legacyRecovery"] as? Bool == true,
                  (current == reported || vpnUnpublishedRecoveryMatches(run: run, preference: preference,
                      predecessor: reportedFields, reportDigest: digest)) else { return nil }
        }
        let proof = try VpnLegacyRecoveryStore.read()
        let originalFields = original?.run.fields ?? proof?.binding.run.fields ?? reportedFields
        guard try vpnRecoveryStopsClear(in: groupDirectory(), for: [run, reportedFields, originalFields]) else { return nil }
        let point = VpnLegacyRecoveryProof.Report(run: reported, digest: digest)
        let earlierClaim = (preference["legacyPreviousClaim"] as? [String: Any]).flatMap(VpnLegacyRecoveryBinding.Identity.init)
        guard preference["legacyPreviousClaim"] == nil || earlierClaim != nil else { return nil }
        let matches = proof?.binding.profile == profileIdentity && proof?.matches(point, original: original) == true &&
            proof?.matchesIntent(current: originalIsCurrent ? nil : current, previousClaim: earlierClaim) == true
        return (original, originalIsCurrent, digest, proof, matches, current)
    }

    // The extension holds the same lock from reading the inbox through publishing its
    // first recovery report. An unchanged predecessor can therefore fence an unclaimed
    // request without asking NE to Stop it or claiming the provider has exited.
    private func fenceSubmittedRecovery(_ manager: NETunnelProviderManager, run: [String: Any], forRetry: Bool) throws -> Bool {
        let lock = try lockRecoverySubmission()
        defer { Darwin.close(lock) }
        guard manager.isEnabled, let preference = try readPreferenceIntent(),
              vpnIdentityMatches(run, runtimeIdentity(manager, preference: preference)),
              let saved = try readLifecycleReport(),
              let predecessor = saved.document["identity"] as? [String: Any],
              try stopIntent(for: run) == nil else { return false }
        if preference["legacyRecovery"] as? Bool == true {
            guard try stopIntent(for: predecessor) == nil, !forRetry, let sessionID = run["sessionID"] as? String,
                  let candidate = try legacyRecoveryCandidate(manager, preference: preference, fencingSession: sessionID),
                  !candidate.originalIsCurrent, candidate.proofMatches else { return false }
            try fenceRecoveryIntent(preference)
            if uncertainSession == sessionID { uncertainSession = nil; uncertainReason = nil }
            return true
        }
        let digest = SHA256.hash(data: saved.bytes).map { String(format: "%02x", $0) }.joined()
        guard vpnUnpublishedRecoveryMatches(run: run, preference: preference, predecessor: predecessor, reportDigest: digest)
        else { return false }
        if try stopIntent(for: predecessor) != nil {
            let status = manager.connection.status
            guard let failedStop = VpnFailedStopRecovery(report: saved.document, reportDigest: digest, directory: try directory()),
                  vpnIdentityMatches(failedStop.predecessor.fields, predecessor),
                  status == .disconnected || (!forRetry && (status == .connecting || status == .disconnecting))
            else { return false }
            // An earlier submission cannot have published this predecessor's
            // report, and the admission lock still excludes it from doing so.
            try fenceRecoveryIntent(preference)
            if uncertainSession == run["sessionID"] as? String {
                uncertainSession = nil; uncertainReason = nil
            }
            return true
        }

        if forRetry {
            let latest = try snapshot(manager)
            guard latest["providerRecoveryDigest"] as? String == digest,
                  manager.connection.status == .disconnected else { return false }
        } else {
            let status = manager.connection.status
            guard status == .connecting || status == .disconnected || status == .disconnecting else { return false }
        }
        try fenceRecoveryIntent(preference)
        return true
    }

    private func fenceRecoveryIntent(_ preference: [String: Any]) throws {
        guard preference["recoveryStartFenced"] as? Bool != true else { return }
        var fenced = preference
        fenced["recoveryStartFenced"] = true
        try writePreferenceIntent(fenced)
    }

    @objc func status(_ invoke: Invoke) {
        let checkDisconnect = (try? invoke.parseArgs(StatusArgs.self))?.checkDisconnect == true
        DispatchQueue.main.async {
            var completed = false
            let deadline = DispatchWorkItem {
                guard !completed else { return }; completed = true
                invoke.reject("Reading system VPN preferences timed out; state is unknown")
            }
            DispatchQueue.main.asyncAfter(deadline: .now() + 10, execute: deadline)
            let finish: (Result<[String: Any], Error>) -> Void = { snapshot in
                guard !completed else { return }; completed = true; deadline.cancel()
                do { invoke.resolve(try snapshot.get()) } catch { invoke.reject(error.localizedDescription) }
            }
            if let manager = self.statusManager,
               !checkDisconnect || (manager.connection.status != .invalid && manager.connection.status != .disconnected) {
                self.readSnapshot(manager, checkDisconnect: checkDisconnect, completion: finish); return
            }
            let epoch = self.statusEpoch
            self.loadManager(create: false) { result in
                guard !completed else { return }
                do {
                    let manager = try result.get().manager
                    if self.statusEpoch == epoch { self.statusManager = manager }
                    self.readSnapshot(manager, checkDisconnect: checkDisconnect, completion: finish)
                } catch { finish(.failure(error)) }
            }
        }
    }

    /// Wakes the Rust status cache on NE status changes, provider report writes
    /// and foreground entry. Events carry no state; Rust rereads `status`.
    @objc func observeStatusEvents(_ invoke: Invoke) {
        do {
            let events = try invoke.parseArgs(StatusEventsArgs.self).events
            DispatchQueue.main.async { [self] in
                // Observers are registered once per process; a later call only replaces the channel.
                defer { self.statusEvents = events; invoke.resolve() }
                guard self.statusEvents == nil else { return }
                for name in [Notification.Name.NEVPNConfigurationChange, UIApplication.willEnterForegroundNotification,
                             UIScene.willEnterForegroundNotification] {
                    _ = NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                        guard let self else { return }
                        self.statusManager = nil
                        self.statusEvents?.send(JsonObject())
                    }
                }
                if let name = vpnStatusNotificationName() {
                    CFNotificationCenterAddObserver(CFNotificationCenterGetDarwinNotifyCenter(),
                                                    Unmanaged.passRetained(self).toOpaque(), { _, observer, _, _, _ in
                        guard let observer else { return }
                        let plugin = Unmanaged<VpnPlugin>.fromOpaque(observer).takeUnretainedValue()
                        DispatchQueue.main.async { plugin.statusEvents?.send(JsonObject()) }
                    }, name.rawValue, nil, .deliverImmediately)
                }
            }
        } catch { invoke.reject(error.localizedDescription) }
    }

    private func readSnapshot(_ manager: NETunnelProviderManager?, profileExists: Bool? = nil, checkDisconnect: Bool,
                              startOperation: VpnOperation? = nil,
                              completion: @escaping (Result<[String: Any], Error>) -> Void) {
        do {
            let initial = try snapshot(manager, profileExists: profileExists, startOperation: startOperation)
            guard checkDisconnect, let manager, initial["profileExists"] as? Bool == true,
                  manager.connection.status == .disconnected, initial["lastError"] != nil,
                  let identity = try readRuntimeIdentity(manager)
            else { completion(.success(initial)); return }
            manager.connection.fetchLastDisconnectError { error in
                DispatchQueue.main.async {
                    self.loadManager(create: false) { reloaded in
                        completion(Result {
                            guard let current = try reloaded.get().manager,
                                  current.connection.status == .disconnected,
                                  vpnIdentityMatches(identity, try self.readRuntimeIdentity(current))
                            else { throw vpnError("CleanupUnknown: VPN profile changed during disconnect observation") }
                            var observed = try self.snapshot(current, startOperation: startOperation)
                            if let error = error as NSError?, error.domain == NEVPNConnectionErrorDomain {
                                observed["systemDisconnectError"] = "\(error.domain) (\(error.code))"
                                if error.code == NEVPNConnectionError.pluginFailed.rawValue,
                                   !self.preferenceMutation.pending,
                                   self.pendingPreferenceFailure(try self.readPreferenceIntent()) == nil,
                                   self.uncertainReason == nil || (self.uncertainSession != nil
                                       && self.uncertainSession == identity["sessionID"] as? String),
                                   let report = try self.readLifecycleReport()?.document,
                                   vpnMayReuseProfileAfterProviderExit(identity: identity, report: report) {
                                    if observed.removeValue(forKey: "providerRecoveryDigest") != nil {
                                        observed["cleanupEvidence"] = "CleanupUnknown"
                                    }
                                    observed["providerExitedWithoutStores"] = true
                                }
                            }
                            return observed
                        })
                    }
                }
            }
        } catch { completion(.failure(error)) }
    }

    private func observe(_ op: VpnOperation, wanted: NEVPNStatus) {
        guard let manager = op.manager else { return }
        op.observer = NotificationCenter.default.addObserver(forName: .NEVPNStatusDidChange, object: manager.connection, queue: .main) { _ in
            self.check(op, wanted: wanted)
        }
    }
    private func prepareStop(_ op: VpnOperation) {
        guard current(op), let manager = op.manager else { return }
        let expected = op.identity ?? [:]
        op.awaitingStopObservation = true
        vpnPrepareOrdinaryStop(
            expected: expected, nonce: op.stopArgs?.observationNonce ?? "",
            stopRequestID: op.requestID, expectedGeneration: op.stopArgs?.expectedExtensionGeneration,
            isCurrent: { self.current(op) },
            schedule: { seconds, action in
                DispatchQueue.main.asyncAfter(deadline: .now() + seconds, execute: action)
            },
            observe: { recorded, reply in
                guard let values = try self.readRuntimeIdentity(manager), vpnIdentityMatches(expected, values),
                      let session = manager.connection as? NETunnelProviderSession else { reply(nil); return }
                var context = values
                context["command"] = "prepareStop"
                context["stopRequestID"] = op.requestID
                context["observationNonce"] = op.stopArgs?.observationNonce
                if let expectedGeneration = op.stopArgs?.expectedExtensionGeneration {
                    context["extensionGeneration"] = expectedGeneration
                }
                try session.sendProviderMessage(JSONSerialization.data(withJSONObject: context)) { data in
                    DispatchQueue.main.async { reply(data) }
                }
                func awaitRecord() throws {
                    try session.sendProviderMessage(Data("status".utf8)) { data in
                        DispatchQueue.main.async {
                            let report = data.flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
                            if report?["operationRequestID"] as? String == op.requestID { recorded(); return }
                            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
                                if self.current(op), op.awaitingStopObservation { try? awaitRecord() }
                            }
                        }
                    }
                }
                try? awaitRecord()
            },
            reload: { reply in
                self.loadManager(create: false) { result in
                    reply(Result {
                        guard let currentManager = try result.get().manager else {
                            throw vpnError("CleanupUnknown: The current manager changed before Stop")
                        }
                        return currentManager
                    })
                }
            },
            identity: { (currentManager: NETunnelProviderManager) in
                try? self.readRuntimeIdentity(currentManager)
            },
            retainObservation: { observation in
                op.stopObservation = observation
                op.awaitingStopObservation = false
                self.check(op, wanted: .disconnected)
            },
            dispatch: { currentManager in
                op.manager = currentManager
                // A proof-bearing Stop keeps waiting for the registered worker
                // terminal. The fallback dispatch itself cannot settle it.
                if op.stopArgs?.stopOnly == true { op.awaitingStopObservation = false }
                self.observe(op, wanted: .disconnected)
                currentManager.connection.stopVPNTunnel()
                self.check(op, wanted: .disconnected)
            },
            failure: { self.finish(op, error: $0) })
    }
    private func check(_ op: VpnOperation, wanted: NEVPNStatus, allowInitialDisconnected: Bool = false) {
        guard current(op), let manager = op.manager else { return }
        let status = manager.connection.status
        if wanted == .disconnected, status == .disconnected || status == .invalid { finishStopped(op); return }
        if wanted == .connected, status == .connected {
            guard !op.managedActivationPending else { return }
            guard !op.readingReady, let identity = op.identity else { return }
            op.readingReady = true
            readLiveSession(manager, expectedIdentity: identity, nonce: freshVpnRequestID("start-observe")) { result in
                guard self.current(op) else { return }
                switch result {
                case .success(let observed):
                    if let recovery = op.failedStopRecovery, let unconfirmed = self.unconfirmedStop,
                       recovery.matches(unconfirmed) {
                        self.unconfirmedStop = nil
                        if self.uncertainSession == recovery.predecessor.sessionID {
                            self.uncertainSession = nil; self.uncertainReason = nil
                        }
                    }
                    self.finish(op, snapshot: observed)
                case .failure(let error):
                    self.uncertainSession = identity["sessionID"] as? String
                    self.uncertainReason = error.localizedDescription
                    self.finish(op, error: error)
                }
            }
        } else if wanted == .connected, !allowInitialDisconnected, status == .disconnected || status == .invalid {
            manager.connection.fetchLastDisconnectError { error in
                DispatchQueue.main.async {
                    guard self.current(op) else { return }
                    // NE can report disconnection before delivering an activation reply.
                    if op.managedActivationPending, let generation = op.managedActivationGeneration,
                       let identity = op.identity, vpnIdentityMatches(identity, try? self.readRuntimeIdentity(manager)),
                       let report = try? self.readLifecycleReport()?.document,
                       let detail = vpnFailedActivationRuleSourceError(identity: identity, report: report, generation: generation) {
                        self.finish(op, error: vpnError(detail), noStoreEligible: false)
                        return
                    }
                    if let failure = error as NSError?, failure.domain == NEVPNConnectionErrorDomain {
                        Logger(subsystem: "com.polaris.app", category: "VPN").error(
                            "NE disconnect error observed during Start: \(failure.domain, privacy: .public) (\(failure.code, privacy: .public))")
                    }
                    let report = try? self.snapshot(manager)
                    let message = report?["cleanupError"] as? String ?? report?["lastError"] as? String
                    self.finish(op, error: error ?? vpnError(message ?? "The packet tunnel stopped before connecting."))
                }
            }
        }
    }
    /// This outcome only says the addressed NE connection is no longer active.
    /// It does not claim Go writers, directory IO, or settings have drained.
    private func finishOrdinaryStop(_ op: VpnOperation) {
        guard current(op), !op.readingStopped, let expected = op.identity else { return }
        op.readingStopped = true
        loadManager(create: false) { result in
            guard self.current(op) else { return }
            do {
                guard let manager = try result.get().manager,
                      manager.connection.status == .disconnected || manager.connection.status == .invalid,
                      vpnIdentityMatches(expected, try self.readRuntimeIdentity(manager))
                else { throw vpnError("CleanupUnknown: Original ordinary Stop owner changed or remains active") }
                if op.stopArgs?.ordinaryStop == true {
                    let prior = try self.snapshot(manager, includeHostUncertainty: false)
                    if vpnIdempotentStopIsConfirmed(evidence: prior, expectedGeneration: op.stopArgs?.expectedExtensionGeneration) {
                        self.finish(op, snapshot: prior)
                        return
                    }
                }
                self.finish(op, snapshot: ["status": manager.connection.status.rawValue,
                    "running": false, "active": false, "profileExists": true,
                    "ownership": "ownedSessionUnproven", "sessionId": expected["sessionID"] as? String ?? "",
                    "requestId": expected["requestID"] as? String ?? "", "configDigest": expected["configDigest"] as? String ?? "",
                    "cleanupEvidence": "CleanupUnknown"])
            } catch { self.finish(op, error: error) }
        }
    }

    private func finishStopped(_ op: VpnOperation) {
        guard current(op), !op.readingStopped else { return }
        if op.awaitingStopObservation {
            // The original provider's atomic write precedes NE
            // disconnect. An ordinary Stop may use that exact report even if
            // the framework tears down its deferred IPC reply.
            guard op.stopArgs?.ordinaryStop == true,
                  let snapshot = try? snapshot(op.manager, stopRequestID: op.requestID, includeHostUncertainty: false),
                  vpnIdempotentStopIsConfirmed(evidence: snapshot, expectedGeneration: op.stopArgs?.expectedExtensionGeneration)
            else { return }
            uncertainSession = nil; uncertainReason = nil
            finish(op, snapshot: snapshot)
            return
        }
        if op.stopArgs?.stopOnly == true { finishOrdinaryStop(op); return }
        if let observation = op.stopObservation, let expected = op.identity, let args = op.stopArgs {
            op.readingStopped = true
            loadManager(create: false) { result in
                guard self.current(op) else { return }
                do {
                    guard let manager = try result.get().manager,
                          manager.connection.status == .disconnected || manager.connection.status == .invalid,
                          vpnIdentityMatches(expected, try self.readRuntimeIdentity(manager)),
                          observation["observationNonce"] as? String == args.observationNonce,
                          let report = observation["report"] as? [String: Any],
                          vpnIdentityMatches(expected, report["identity"] as? [String: Any])
                    else { throw vpnError("CleanupUnknown: Live Stop observation changed original manager") }
                    var snapshot: [String: Any] = ["status": manager.connection.status.rawValue,
                        "running": false, "active": false, "profileExists": true]
                    let evidence = vpnRetirementEvidence(profileIdentity: expected, expectedIdentity: expected,
                        observation: observation, nonce: args.observationNonce, stopRequestID: args.requestID,
                        expectedGeneration: args.expectedExtensionGeneration)
                        ?? vpnSessionEvidence(profileIdentity: expected, report: report, stopRequestID: args.requestID)
                    snapshot.merge(evidence) { _, live in live }
                    if let directory = vpnDirectoryRetirementEvidence(profileIdentity: expected, expectedIdentity: expected,
                        observation: observation, nonce: args.observationNonce, stopRequestID: args.requestID,
                        expectedGeneration: args.expectedExtensionGeneration) {
                        snapshot.merge(directory) { _, live in live }
                    }
                    if let failure = vpnStopFailure(evidence: snapshot, profileExists: true) { throw vpnError(failure) }
                    self.uncertainSession = nil; self.uncertainReason = nil
                    self.finish(op, snapshot: snapshot)
                } catch { self.finish(op, error: error) }
            }
            return
        }
        do {
            var status = try snapshot(op.manager, stopRequestID: op.requestID, includeHostUncertainty: false)
            if status["runtimeStopped"] as? Bool == true, status["cleanupError"] == nil, status["lastError"] == nil {
                uncertainSession = nil; uncertainReason = nil
            } else if let uncertainReason { status["lastError"] = uncertainReason }
            if let failure = vpnStopFailure(evidence: status, profileExists: op.manager != nil) { throw vpnError(failure) }
            finish(op, snapshot: status)
        } catch {
            recordStopUncertainty(op, reason: error.localizedDescription)
            finish(op, error: error)
        }
    }

    private func recordStopUncertainty(_ op: VpnOperation, reason: String) {
        let sessionID = op.identity?["sessionID"] as? String
        let hadNoUncertainty = uncertainSession == nil && uncertainReason == nil
        guard hadNoUncertainty || uncertainSession == sessionID else { return }
        let previousStop = unconfirmedStop
        // An unsuccessful readback retry has not replaced the original durable Stop.
        if let previousStop, !previousStop.canBeReplaced(by: op.submittedStop) { return }
        vpnRecordStopFailure(sessionID: sessionID, reason: reason,
                             uncertainSession: &uncertainSession, uncertainReason: &uncertainReason)
        if hadNoUncertainty || previousStop != nil {
            unconfirmedStop = op.submittedStop
        }
    }

    private func runtimeIdentity(_ manager: NETunnelProviderManager?, preference: [String: Any]?) -> [String: Any]? {
        vpnRuntimeIdentity(profile: (manager?.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration,
                           preference: preference)
    }

    private func readRuntimeIdentity(_ manager: NETunnelProviderManager) throws -> [String: Any]? {
        try runtimeIdentity(manager, preference: readPreferenceIntent())
    }

    private func snapshot(_ manager: NETunnelProviderManager?, stopRequestID: String? = nil,
                          includeHostUncertainty: Bool = true, profileExists: Bool? = nil,
                          startOperation: VpnOperation? = nil) throws -> [String: Any] {
        let ne = manager?.connection.status ?? .invalid
        let active = ne == .connecting || ne == .connected || ne == .reasserting || ne == .disconnecting
        let exists = profileExists ?? (manager != nil)
        var result: [String: Any] = ["status": ne.rawValue, "running": ne == .connected || ne == .reasserting,
                                    "active": active, "profileExists": exists, "ownership": exists ? "profileMatchedUnattested" : "unobserved",
                                    "cleanupEvidence": "CleanupUnknown"]
        let preference = try readPreferenceIntent()
        let preferenceError = pendingPreferenceFailure(preference)
        guard let values = runtimeIdentity(manager, preference: preference) else {
            if !exists, ne == .invalid || ne == .disconnected, !preferenceMutation.pending, preferenceError == nil,
               startOperation.map(current) ?? (operation == nil),
               let preference, let report = try? readLifecycleReport(),
               let ended = try vpnRemovedProfileRunEnd(preference: preference, report: report.document,
                                                      directory: groupDirectory()) {
                result.merge(ended) { _, evidence in evidence }
                return result
            }
            if includeHostUncertainty, stopRequestID == nil, exists, uncertainReason == nil, !preferenceMutation.pending,
               ne == .invalid || ne == .disconnected, startOperation.map(current) ?? (operation == nil),
               let profile = (manager?.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration,
               vpnIsLegacyFailedProfileSave(profile: profile, preference: preference),
               try vpnTerminalReportConfirmsStop(identity: profile, report: readLifecycleReport()?.document,
                                                 status: ne.rawValue, stopRequestID: stopIntent(for: profile)) {
                result["cleanupEvidence"] = vpnLegacyFailedSaveProfileReusable
                return result
            }
            if includeHostUncertainty, uncertainSession == nil { result["lastError"] = uncertainReason }
            if let preferenceError { result["lastError"] = preferenceError }
            if result["lastError"] == nil, let error = vpnIdleFailure(evidence: result, profileExists: exists, active: active) { result["lastError"] = error }
            return result
        }
        let saved = try readLifecycleReport()
        let report = saved?.document
        let expectedStop = try stopRequestID ?? stopIntent(for: values)
        result.merge(vpnSessionEvidence(profileIdentity: values, report: report, stopRequestID: expectedStop)) { _, evidence in evidence }
        if active, expectedStop != nil ||
            (result["ownership"] as? String == "ownedSessionReported" &&
                (result["lifecycle"] as? String == "stopping" || report?["stopSourceGeneration"] != nil)) {
            result["stopInFlight"] = true
        }
        if includeHostUncertainty, stopRequestID == nil, exists, !preferenceMutation.pending, preferenceError == nil,
           startOperation.map(current) ?? (operation == nil),
           let unconfirmedStop, unconfirmedStop.isSettled(evidence: result, managerIdentity: values,
                                                          stopIntent: expectedStop, report: report) {
            uncertainSession = nil; uncertainReason = nil
        }
        if includeHostUncertainty, uncertainReason != nil,
           uncertainSession == nil || values["sessionID"] as? String == uncertainSession { result["lastError"] = uncertainReason }
        if let preferenceError { result["lastError"] = preferenceError }
        var failedStopBlocker = "profile-or-host-state"
        if includeHostUncertainty, stopRequestID == nil, exists, manager?.isEnabled == true, ne == .disconnected,
           !preferenceMutation.pending, preferenceError == nil, startOperation.map(current) ?? (operation == nil),
           let saved, saved.document["lifecycle"] as? String == "uncertain",
           preference?["profileIdentity"] != nil, preference?["unsubmittedIdentity"] == nil {
            let digest = SHA256.hash(data: saved.bytes).map { String(format: "%02x", $0) }.joined()
            if let recovery = VpnFailedStopRecovery(report: saved.document, reportDigest: digest,
                                                   directory: try groupDirectory(), withheld: { failedStopBlocker = $0 }),
               vpnRecoveryReportMatches(run: values, preference: preference,
                                        predecessor: recovery.predecessor.fields, reportDigest: digest),
               uncertainReason == nil || (uncertainSession == recovery.predecessor.sessionID &&
                  unconfirmedStop.map(recovery.matches) == true) ||
                  (uncertainSession == values["sessionID"] as? String &&
                   !vpnIdentityMatches(values, recovery.predecessor.fields) && preference?["recoveryStartFenced"] as? Bool == true) {
                startOperation?.failedStopRecovery = recovery
                return recovery.startEvidence(result)
            }
        }
        if includeHostUncertainty, stopRequestID == nil, result["stopCleanupFailed"] as? Bool == true {
            result["failedStopRecoveryBlocker"] = failedStopBlocker
        }
        if includeHostUncertainty, expectedStop == nil, exists, manager?.isEnabled == true, ne == .disconnected,
           !preferenceMutation.pending, preferenceError == nil, uncertainReason == nil,
           startOperation.map(current) ?? (operation == nil), let saved,
           let predecessor = saved.document["identity"] as? [String: Any],
           try vpnWitnessedProviderExit(identity: predecessor, report: saved.document, directory: groupDirectory()) {
            let digest = SHA256.hash(data: saved.bytes).map { String(format: "%02x", $0) }.joined()
            let failed = saved.document["lifecycle"] as? String == "failed"
            // Failed Start requires a submitted profile/run binding. A
            // digest-bound successor with no report can still be fenced.
            let submitted = preference?["profileIdentity"] != nil && preference?["unsubmittedIdentity"] == nil
                && (!vpnIdentityMatches(values, predecessor) || preference?["recoveryStartFenced"] == nil)
            if vpnRecoveryReportMatches(run: values, preference: preference, predecessor: predecessor, reportDigest: digest),
               try failed ? (submitted && vpnRecoveryStopsClear(in: groupDirectory(), for: [values, predecessor]))
                          : stopIntent(for: predecessor) == nil {
                result["cleanupEvidence"] = vpnProfileReusableAfterProviderExit
                result["providerRecoveryDigest"] = digest
            }
        }
        if let expected = startOperation?.legacyRecoveryDigest, let manager, let preference,
           let candidate = try legacyRecoveryCandidate(manager, preference: preference),
           candidate.reportDigest == expected, candidate.proofMatches, let proof = candidate.proof,
           candidate.originalIsCurrent || preference["recoveryStartFenced"] as? Bool == true,
           proof.permits(proof.binding, tick: VpnLegacyRecoveryStore.tick()) {
            result["providerRecoveryDigest"] = expected
            result["legacyRecovery"] = true
            result["legacyPreviousClaim"] = proof.claim?.firstReport.run.fields
        }
        if result["lastError"] == nil {
            // Status observes without an operation. Start checks again within
            // its own current transaction, before either config or preferences change.
            if exists, !preferenceMutation.pending, ne == .invalid || ne == .disconnected,
               startOperation.map(current) ?? (operation == nil),
               vpnProfileWasNeverSubmitted(preference: preference, identity: values, report: report) {
                result["cleanupEvidence"] = "ProfileNeverSubmitted"
            } else if let error = vpnIdleFailure(evidence: result, profileExists: exists, active: active) {
                result["lastError"] = error
            }
        }
        return result
    }

    private func readLifecycleReport() throws -> (document: [String: Any], bytes: Data)? {
        let url = try directory().appendingPathComponent("tunnel-lifecycle.json")
        let contents: Data
        do { contents = try Data(contentsOf: url) }
        catch let error as CocoaError where error.code == .fileReadNoSuchFile { return nil }
        guard let report = (try? JSONSerialization.jsonObject(with: contents)) as? [String: Any] else {
            throw vpnError("The VPN lifecycle report is unreadable; cleanup is unknown")
        }
        return (report, contents)
    }

    private func lockRecoverySubmission() throws -> Int32 {
        let path = try directory().path
        let descriptor = open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard descriptor >= 0 else { throw vpnError("ReadyUnknown: VPN recovery directory is unavailable") }
        guard flock(descriptor, LOCK_EX | LOCK_NB) == 0 else {
            Darwin.close(descriptor)
            throw vpnError("ReadyUnknown: Another provider is admitting a Start")
        }
        return descriptor
    }

    private func writePreferenceIntent(_ intent: [String: Any]) throws {
        let url = try directory().appendingPathComponent("vpn-preference-intent.json")
        try JSONSerialization.data(withJSONObject: intent).write(to: url,
            options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
    private func finishPreferenceIntent(_ requestID: String, settled: [String: Any]?) throws {
        guard let object = try readPreferenceIntent(), vpnPreferencePending(object) == true,
              object["requestID"] as? String == requestID else {
            throw vpnError("The reconciled VPN preference write has no matching intent.")
        }
        // Only the old save callback used the two-field failure format.
        try writePreferenceIntent(settled ?? ["requestID": requestID, "pending": false, "operation": "save"])
    }
    private func readPreferenceIntent() throws -> [String: Any]? {
        let url = try directory().appendingPathComponent("vpn-preference-intent.json")
        let contents: Data
        do { contents = try Data(contentsOf: url) }
        catch let error as CocoaError where error.code == .fileReadNoSuchFile { return nil }
        guard let object = (try? JSONSerialization.jsonObject(with: contents)) as? [String: Any],
              vpnPreferencePending(object) != nil else { throw vpnError("VPN preference intent is unreadable; state is unknown") }
        return object
    }
    private func pendingPreferenceFailure(_ preference: [String: Any]?) -> String? {
        vpnPreferencePending(preference) == true
            ? "A VPN preference write was submitted without a reconciled completion; no new profile may be created or changed." : nil
    }
    private func writeStopIntent(_ op: VpnOperation) throws {
        try writeStopIntent(values: op.identity ?? [:], requestID: op.requestID)
        if let identity = op.identity {
            op.submittedStop = VpnUnconfirmedStop(identity: identity, requestID: op.requestID,
                                                 sourceGeneration: op.stopArgs?.expectedExtensionGeneration)
        }
    }
    private func writeStopIntent(values: [String: Any], requestID: String) throws {
        let lock = try lockRecoverySubmission()
        defer { Darwin.close(lock) }
        var values = values
        values["stopRequestID"] = requestID
        let url = try directory().appendingPathComponent("vpn-stop-intent.json")
        try JSONSerialization.data(withJSONObject: values).write(to: url,
            options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
    private func stopIntent(for values: [String: Any]) throws -> String? {
        let url = try directory().appendingPathComponent("vpn-stop-intent.json")
        guard FileManager.default.fileExists(atPath: url.path) else { return nil }
        guard let object = try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any] else { throw vpnError("VPN stop intent is unreadable") }
        guard object["sessionID"] as? String == values["sessionID"] as? String,
              object["requestID"] as? String == values["requestID"] as? String,
              object["configDigest"] as? String == values["configDigest"] as? String else { return nil }
        guard let requestID = object["stopRequestID"] as? String, !requestID.isEmpty else { throw vpnError("VPN stop intent has no request identity") }
        return requestID
    }

    private func finish(_ op: VpnOperation, error: Error? = nil, snapshot: [String: Any]? = nil, noStoreEligible: Bool = true) {
        guard operation === op, generation == op.generation, !op.completed else { return }
        op.completed = true
        op.managedConfig = nil
        op.managedMeasurementCapture = nil
        op.preflightPending = false
        op.preflightContinuation = { _ in }
        op.startIntent?.finish()
        operation = nil
        op.deadline?.cancel()
        if let observer = op.observer { NotificationCenter.default.removeObserver(observer) }
        if let error, noStoreEligible, let terminal = op.startIntent?.noStoreTerminal() {
            op.invoke.resolve(["nativeNoStoreTerminal": terminal, "startError": error.localizedDescription])
        }
        else if let error { op.invoke.reject(error.localizedDescription) }
        else { op.invoke.resolve(snapshot ?? ["cleanupEvidence": "CleanupUnknown"]) }
    }
}
private func vpnError(_ message: String) -> NSError {
    NSError(domain: "PolarisVPN", code: 1, userInfo: [NSLocalizedDescriptionKey: message])
}
@_cdecl("init_plugin_polaris_ios")
public func initPlugin() -> Plugin {
    // Tauri builds the Tao event loop (and registers its delegate classes)
    // before initializing plugins, and runs UIApplicationMain afterwards.
    MainActor.assumeIsolated { ScreenOrientation.installLegacyDelegate() }
    return VpnPlugin()
}
