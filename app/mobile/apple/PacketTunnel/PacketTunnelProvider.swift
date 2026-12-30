import CryptoKit
import Darwin
import Foundation
import Libbox
import NetworkExtension
import ObjectiveC
import os

@_silgen_name("polaris_ios_tailnet_open")
private func openTailnetPlanner(_ bytes: UnsafePointer<UInt8>?, _ length: Int) -> OpaquePointer?
@_silgen_name("polaris_ios_tailnet_plan")
private func planTailnetRoutes(_ planner: OpaquePointer, _ bytes: UnsafePointer<UInt8>?, _ length: Int)
    -> UnsafeMutablePointer<CChar>?
@_silgen_name("polaris_ios_tailnet_free_plan")
private func freeTailnetPlan(_ result: UnsafeMutablePointer<CChar>)
@_silgen_name("polaris_ios_tailnet_settle")
private func settleTailnetPlan(_ planner: OpaquePointer, _ confirmed: UInt8)
@_silgen_name("polaris_ios_tailnet_close")
private func closeTailnetPlanner(_ planner: OpaquePointer)

private struct TunnelTrafficReply: Encodable {
    let observationNonce: String
    let identity: TunnelIdentity
    let extensionGeneration: UInt64
    let history: TunnelTrafficWindow.Snapshot
    let encryptedDnsState: Int32
}

/// One read-only Status stream per tunnel generation. Dial/retry and disconnect
/// never occupy the provider worker that has to finish a real Stop.
private final class TunnelTrafficMonitor {
    private let queue: DispatchQueue
    private let lifecycle: TunnelLifecycle
    let identity: TunnelIdentity
    let generation: UInt64
    private let lock = NSLock()
    private var history = TunnelTrafficWindow()
    private var encryptedDnsState: Int32 = 0
    private var client: LibboxCommandClient?
    private var handler: Handler?
    private var lastWidgetCheckpoint: UInt64
    private let checkpointWidgetTraffic: () -> Void
    private var finished = false

    init(queue: DispatchQueue, lifecycle: TunnelLifecycle, identity: TunnelIdentity, generation: UInt64,
         lastWidgetCheckpoint: UInt64, checkpointWidgetTraffic: @escaping () -> Void) {
        self.queue = queue; self.lifecycle = lifecycle
        self.identity = identity; self.generation = generation
        self.lastWidgetCheckpoint = lastWidgetCheckpoint
        self.checkpointWidgetTraffic = checkpointWidgetTraffic
    }

    func start() {
        queue.async { [weak self] in self?.connect() }
    }

    func stop() {
        lock.lock()
        finished = true
        handler = nil
        encryptedDnsState = 0
        lock.unlock()
        queue.async {
            let client = self.client
            self.client = nil
            try? client?.disconnect()
        }
    }

    private var current: Bool { lifecycle.admitsTraffic(identity: identity, generation: generation) }

    private func connect() {
        guard current, client == nil else { return }
        let handler = Handler(self)
        let options = LibboxCommandClientOptions()
        options.addCommand(LibboxCommandStatus)
        options.statusInterval = 1_000_000_000
        guard let client = LibboxNewCommandClient(handler, options) else { return }
        lock.lock()
        guard !finished else { lock.unlock(); return }
        self.handler = handler
        lock.unlock()
        self.client = client
        do { try client.connect() }
        catch { disconnected(handler) }
    }

    private func disconnected(_ original: Handler) {
        // Go may call this from inside its receiver. Never close that receiver
        // recursively or let a cancelled receiver reopen the extension stream.
        queue.async { [weak self] in
            guard let self, self.clearHandler(ifCurrent: original) else { return }
            let client = self.client
            self.client = nil
            try? client?.disconnect()
            guard self.current else { return }
            self.queue.asyncAfter(deadline: .now() + 1) { [weak self] in self?.connect() }
        }
    }

    @discardableResult
    private func clearHandler(ifCurrent original: Handler) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard handler === original else { return false }
        handler = nil
        // A stream gap is not a new DNS observation for this tunnel.
        history.markGap()
        return true
    }

    private func record(_ message: LibboxStatusMessage?, from source: Handler) {
        let time = TunnelTrafficWindow.now()
        guard current else { return }
        lock.lock(); defer { lock.unlock() }
        guard handler === source else { return }
        // DNS is independent of traffic counters and the chart cursor.
        guard let message else { history.markGap(); return }
        encryptedDnsState = message.encryptedDnsState
        guard message.trafficAvailable, message.uplinkTotal >= 0, message.downlinkTotal >= 0
        else { history.markGap(); return }
        let observedAt = UInt64(max(0, Date().timeIntervalSince1970 * 1_000))
        history.record(at: time, observedAt: observedAt, upload: UInt64(message.uplinkTotal),
                       download: UInt64(message.downlinkTotal), connections: UInt32(max(0, message.connectionsIn)))
        // Use the existing status callback to prompt a sparse checkpoint, without using
        // its per-generation counters for the installation's totals.
        guard time - lastWidgetCheckpoint >= 60_000 else { return }
        lastWidgetCheckpoint = time
        checkpointWidgetTraffic()
    }

    func read(nonce: String, after: TunnelTrafficWindow.Cursor?) -> TunnelTrafficReply? {
        guard current else { return nil }
        lock.lock()
        let reply = TunnelTrafficReply(observationNonce: nonce, identity: identity,
                                       extensionGeneration: generation,
                                       history: history.snapshot(now: TunnelTrafficWindow.now(), after: after),
                                       encryptedDnsState: encryptedDnsState)
        lock.unlock()
        guard current else { return nil }
        return reply
    }

    private final class Handler: NSObject, LibboxCommandClientHandlerProtocol {
        private weak var owner: TunnelTrafficMonitor?
        init(_ owner: TunnelTrafficMonitor) { self.owner = owner }
        func writeStatus(_ message: LibboxStatusMessage?) { owner?.record(message, from: self) }
        func disconnected(_ message: String?) { owner?.disconnected(self) }
        func connected() {}
        func clearLogs() {}
        func initializeClashMode(_ modeList: LibboxStringIteratorProtocol?, currentMode: String?) {}
        func setDefaultLogLevel(_ level: Int32) {}
        func updateClashMode(_ newMode: String?) {}
        func write(_ events: LibboxConnectionEvents?) {}
        func writeGroups(_ message: LibboxOutboundGroupIteratorProtocol?) {}
        func writeLogs(_ messageList: LibboxLogIteratorProtocol?) {}
        func writeOutbounds(_ message: LibboxOutboundGroupItemIteratorProtocol?) {}
    }
}

private final class TailnetStatusProjection: NSObject, LibboxTailscaleStatusHandlerProtocol {
    private struct Frame: Encodable {
        let tag: String
        let running: Bool
        let logged_out: Bool
        let self_id: String?
        let addresses: [String]
        let peers: [Peer]

        static func withdrawn(_ tag: String) -> Self {
            Self(tag: tag, running: false, logged_out: true, self_id: nil, addresses: [], peers: [])
        }
    }

    private struct Peer: Encodable {
        let id: String?
        let addresses: [String]
        let expired: Bool
        let online: Bool
    }

    private let identities: [String: String]
    private let lock = NSLock()
    private var latest: Data?
    private var queued = false
    private var ended = false
    private var withdrawn = Set<String>()
    private let delivery: (TailnetStatusProjection) -> Void

    init(identities: [String: String], withdrawn: Set<String>, delivery: @escaping (TailnetStatusProjection) -> Void) {
        self.identities = identities
        self.withdrawn = withdrawn
        self.delivery = delivery
    }

    func onError(_ message: String?) {
        lock.lock()
        ended = true
        latest = nil
        let schedule = !queued
        queued = true
        lock.unlock()
        if schedule { delivery(self) }
    }

    func onStatusUpdate(_ status: LibboxTailscaleStatusUpdate?) {
        guard let endpoints = status?.endpoints() else { return }
        var bytes = 0
        func observe(_ peer: LibboxTailscalePeer?) -> Peer? {
            guard let peer else { return Peer(id: nil, addresses: [], expired: false, online: false) }
            let id = peer.stableID
            bytes += id.utf8.count + 32
            var addresses = [String]()
            if let items = peer.tailscaleIPs() {
                while items.hasNext() {
                    let address = items.next()
                    bytes += address.utf8.count + 4
                    guard bytes <= 1024 * 1024 else { return nil }
                    addresses.append(address)
                }
            }
            guard bytes <= 1024 * 1024 else { return nil }
            return Peer(id: id.isEmpty ? nil : id, addresses: addresses, expired: peer.expired, online: peer.online)
        }
        var frames = [Frame]()
        while endpoints.hasNext() {
            guard let endpoint = endpoints.next() else { return }
            let tag = endpoint.endpointTag
            guard let selfID = identities[tag] else { continue }
            guard frames.count < identities.count, let own = observe(endpoint.self_) else { return }
            let state = endpoint.backendState
            if state == "NeedsLogin" || state == "NeedsMachineAuth" || own.expired ||
                (state == "Running" && own.id != nil && own.id != selfID) {
                frames.append(.withdrawn(tag))
                continue
            }
            var peers = [Peer]()
            if let groups = endpoint.userGroups() {
                while groups.hasNext() {
                    guard let group = groups.next() else { return }
                    guard let members = group.peers() else { continue }
                    while members.hasNext() {
                        guard let item = members.next(), let peer = observe(item) else { return }
                        peers.append(peer)
                    }
                }
            }
            frames.append(Frame(tag: tag, running: state == "Running",
                                logged_out: false,
                                self_id: own.id, addresses: own.addresses, peers: peers))
        }
        guard !frames.isEmpty else { return }
        lock.lock()
        guard !ended else { lock.unlock(); return }
        for frame in frames where frame.logged_out { withdrawn.insert(frame.tag) }
        frames.removeAll { withdrawn.contains($0.tag) }
        frames.append(contentsOf: withdrawn.sorted().map(Frame.withdrawn))
        guard let document = try? JSONEncoder().encode(frames), document.count <= 2 * 1024 * 1024 else {
            latest = nil
            lock.unlock(); return
        }
        latest = document
        let schedule = !queued
        queued = true
        lock.unlock()
        if schedule { delivery(self) }
    }

    func take() -> (Data, Int)? {
        lock.lock()
        defer { lock.unlock() }
        queued = false
        let frame = latest
        latest = nil
        return frame.map { ($0, withdrawn.count) }
    }

    func live(at withdrawalCount: Int? = nil) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return !ended && (withdrawalCount == nil || withdrawalCount == withdrawn.count)
    }

    func withdrawnIdentities() -> Set<String> {
        lock.lock()
        defer { lock.unlock() }
        return withdrawn
    }
}

private final class TailnetNativePlanner {
    private struct Scope: Decodable {
        struct Binding: Decodable {
            struct Identity: Decodable { let stable_id: String }
            let identity: Identity
        }
        let endpoints: [String: Binding]
    }
    struct Source: Decodable {
        let content: String
        let write: Bool
    }

    struct Plan: Decodable {
        let exclusions: [String]
        let sources: [String: Source]

        init(from decoder: Decoder) throws {
            var values = try decoder.unkeyedContainer()
            exclusions = try values.decode([String].self)
            sources = try values.decode([String: Source].self)
        }
    }

    private let planner: OpaquePointer
    let identities: [String: String]
    init?(_ intent: Data) {
        guard let scope = try? JSONDecoder().decode(Scope.self, from: intent),
              !scope.endpoints.isEmpty, scope.endpoints.count <= 256,
              let handle = intent.withUnsafeBytes({ bytes in
            openTailnetPlanner(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count)
        }) else { return nil }
        planner = handle
        identities = scope.endpoints.mapValues { $0.identity.stable_id }
    }

    deinit { closeTailnetPlanner(planner) }

    func prepare(_ frame: Data) throws -> Plan {
        guard let result = frame.withUnsafeBytes({ bytes in
            planTailnetRoutes(planner, bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count)
        }) else { throw tunnelError("The current tailnet roster could not be admitted") }
        defer { freeTailnetPlan(result) }
        return try JSONDecoder().decode(Plan.self, from: Data(bytes: result, count: strlen(result)))
    }

    func settle(confirmed: Bool) { settleTailnetPlan(planner, confirmed ? 1 : 0) }
}

private final class TailnetRouteWriter {
    let generation: UInt64
    let sequence: UInt64
    let directory: URL
    let planner: TailnetNativePlanner
    var handler: TailnetStatusProjection?
    let sourceInstance: String
    let incarnation: String
    var effectiveDigest: String
    let allowedSources: Set<String>
    var exclusions: [String]
    var sourceDigests: [String: String]
    var withdrawn = Set<String>()
    var subscription: LibboxTailscaleStatusSubscription?

    init(generation: UInt64, sequence: UInt64, directory: URL, planner: TailnetNativePlanner,
         source: TailnetRouteSourceProof, incarnation: String, effectiveDigest: String, exclusions: [String]) {
        self.generation = generation
        self.sequence = sequence
        self.directory = directory
        self.planner = planner
        self.sourceInstance = source.instance
        self.incarnation = incarnation
        self.effectiveDigest = effectiveDigest
        self.allowedSources = Set(source.digests.keys)
        self.exclusions = exclusions
        self.sourceDigests = source.digests
    }

    func stop() {
        let previous = handler
        handler = nil
        if let subscription {
            self.subscription = nil
            try? subscription.close()
        }
        if let previous { withdrawn.formUnion(previous.withdrawnIdentities()) }
    }

    func sourceURL(_ tag: String) throws -> URL {
        guard allowedSources.contains(tag), tag.hasPrefix("tailnet-"), tag != "tailnet-",
              !tag.contains("/"), !tag.contains("\\"), !tag.utf8.contains(0),
              directory.resolvingSymlinksInPath().path == directory.path else {
            throw tunnelError("The original Tailnet source is no longer available")
        }
        return directory.appendingPathComponent(tag + ".json")
    }

    func original(_ path: URL) throws -> Data {
        let fd = path.withUnsafeFileSystemRepresentation { name in
            name.map { open($0, O_RDONLY | O_NOFOLLOW | O_NONBLOCK) } ?? -1
        }
        guard fd >= 0 else { throw tunnelError("The accepted Tailnet source is unavailable") }
        let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
        defer { try? file.close() }
        var metadata = stat()
        guard fstat(fd, &metadata) == 0, (metadata.st_mode & S_IFMT) == S_IFREG,
              metadata.st_size > 0, metadata.st_size <= 1024 * 1024,
              let bytes = try file.read(upToCount: 1024 * 1024 + 1), Int64(bytes.count) == metadata.st_size else {
            throw tunnelError("The accepted Tailnet source is invalid")
        }
        return bytes
    }
}

final class PacketTunnelProvider: NEPacketTunnelProvider {
    private let worker = DispatchQueue(label: "com.polaris.packet-tunnel")
    private let deadlines = DispatchQueue(label: "com.polaris.packet-tunnel-deadlines")
    private let trafficQueue = DispatchQueue(label: "com.polaris.packet-tunnel-traffic", qos: .utility)
    private let lifecycle = TunnelLifecycle()
    private lazy var platform = TunnelPlatform(provider: self)
    // These handles and config bytes are only accessed on worker.
    private var commandServer: LibboxCommandServer?
    private var commandIdentity: TunnelIdentity?
    private var runtimeRestartOwner: TunnelRuntimeRestartOwner?
    private var measurement: TunnelMeasurement?
    private var trafficMonitor: TunnelTrafficMonitor?
    // Set once per CommandServer, including its in-process reloads.
    private var widgetTraffic: (directory: URL, baseline: VpnTrafficTotal, lastCheckpoint: UInt64)?
    private var tailnetWriter: TailnetRouteWriter?
    private var revokedTailnetWriterSequence: UInt64 = 0
    private typealias ManagedBootstrap = (identity: TunnelIdentity, token: UInt64, ownerNonce: String,
                                          completion: TunnelCompletion<Error?>, failedStopRecovery: VpnFailedStopRecovery?)
    private var managedBootstrap: ManagedBootstrap?
    private var reportURL: URL?
    private static let witnessLock = NSLock()
    private static var processWitness: (descriptor: Int32, identity: TunnelProviderWitness)?
    private let reportLock = NSLock()
    private let logger = Logger(subsystem: "com.polaris.app", category: "PacketTunnel")

    override func startTunnel(options: [String: NSObject]?, completionHandler: @escaping (Error?) -> Void) {
        let completion = TunnelCompletion<Error?>(completionHandler)
        do {
            let requested = identity(from: options)
            // Widgets, Control Center and Settings start without the App's options.
            let quick = options?["requestID"] == nil
            let bootstrap = quick || options?["directoryBootstrapVersion"] as? String == "polaris-ios-g4-bootstrap-v1"
            let supplied = options?["configContent"] as? String
            guard let configuration = protocolConfiguration as? NETunnelProviderProtocol,
                  let profile = identity(from: configuration.providerConfiguration),
                  quick || requested != nil,
                  bootstrap ? supplied == nil : (supplied.map { digest($0) == requested?.configDigest } ?? false)
            else { throw tunnelError("The tunnel start options do not identify a profile and configuration") }
            let directory = try sharedDirectory()
            let (run, token, failedStopRecovery, quickStart) =
                try admitStart(requested, profile: profile, directory: directory, managed: bootstrap)
            deadlines.asyncAfter(deadline: .now() + 35) {
                if completion.finish(tunnelError("Tunnel start timed out; runtime and cleanup remain uncertain"), before: {
                    self.lifecycle.timeout(token, "Tunnel start timed out; runtime and cleanup remain uncertain")
                    self.publishReport()
                }) {
                    self.cancelTunnelWithError(tunnelError("Tunnel start timed out"))
                }
            }
            worker.async {
                do {
                    guard self.lifecycle.accepts(token) else { throw tunnelError("Tunnel start was superseded") }
                    let base = try self.sharedDirectory()
                    let working = base.appendingPathComponent("tunnel", isDirectory: true)
                    let temp = working.appendingPathComponent("tmp", isDirectory: true)
                    try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
                    guard bootstrap || supplied?.isEmpty == false else { throw tunnelError("Tunnel configuration is empty") }
                    let setup = LibboxSetupOptions()
                    setup.basePath = vpnLibboxCommandBasePath(base)
                    setup.workingPath = working.path
                    setup.tempPath = temp.path
                    setup.logMaxLines = 500
                    setup.oomKillerEnabled = true
                    setup.crashReportSource = "PolarisPacketTunnel"
                    var error: NSError?
                    LibboxSetup(setup, &error)
                    if let error { throw error }
                    let ownerNonce = UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
                    let constructed = bootstrap
                        ? LibboxNewManagedStrictCommandServer(self.platform, self.platform, base.path, ownerNonce, &error)
                        : LibboxNewStrictCommandServer(self.platform, self.platform, &error)
                    guard let server = constructed else {
                        throw error ?? tunnelError("Libbox command server could not be created")
                    }
                    // Construction already owns OOM/power resources. Retain the handle
                    // before checking the error or Start so failure can close that owner.
                    self.commandServer = server
                    self.commandIdentity = run
                    self.widgetTraffic = (base, VpnTrafficTotal.read(in: base) ?? VpnTrafficTotal(), TunnelTrafficWindow.now())
                    if let error { throw error }
                    #if POLARIS_NATIVE_TUN_V1
                    // Registration is an actual binding call before first Initialize.
                    try server.setRuntimeTunPlatform(self.platform)
                    #endif
                    try server.start()
                    guard self.lifecycle.accepts(token) else { throw tunnelError("Tunnel start was superseded") }
                    if bootstrap {
                        // No service/run/config exists yet. Keep Start pending until
                        // the host verifies this exact server's ABI/source and activates.
                        let pending = (run, token, ownerNonce, completion, failedStopRecovery)
                        guard let quickStart else {
                            self.managedBootstrap = pending
                            // Only the App can activate this start. The 35 s deadline would end it
                            // as well, but as uncertain. Nothing was constructed yet, so end it
                            // earlier with a plain failed report, which the next start can follow.
                            self.worker.asyncAfter(deadline: .now() + 20) {
                                guard self.managedBootstrap?.token == token else { return }
                                self.managedBootstrap = nil
                                self.failManaged(pending, tunnelError("The App did not activate the tunnel start"), nonce: "", reply: nil)
                            }
                            return
                        }
                        guard let capability = self.directoryCapability(server), capability["ownerNonce"] as? String == ownerNonce,
                              capability["participating"] as? Bool == true else {
                            throw tunnelError("The managed directory is unavailable")
                        }
                        guard capability["sourceIdentity"] as? String == quickStart.sourceIdentity else {
                            // Repeating it can never work: the next tap goes straight to the App.
                            try? FileManager.default.removeItem(at: base.appendingPathComponent(VpnQuickStart.leafName))
                            throw tunnelError("The retained configuration belongs to another core")
                        }
                        self.activateManaged(pending, server: server, quickStart, nonce: ownerNonce, reply: nil)
                        return
                    }
                    guard let supplied else { throw tunnelError("Tunnel configuration is absent") }
                    try self.startRuntimeOwnedService(server, config: supplied, token: token)
                    guard self.lifecycle.accepts(token) else { throw tunnelError("Tunnel start finished after cancellation/timeout") }
                    self.lifecycle.retainTailscaleStoreScope(server.exportTailscaleStoreRetirement(), identity: run)
                    self.lifecycle.retainTailscaleDirectoryScope(server.exportTailscaleDirectoryRetirement(), identity: run)
                    guard self.lifecycle.complete(token, phase: "running", stopped: false) else {
                        throw tunnelError("Tunnel ready publication was superseded")
                    }
                    self.startTrafficMonitor(identity: run, generation: token)
                    self.publishReport()
                    completion.finish(nil)
                } catch {
                    self.closeCore()
                    self.lifecycle.complete(token, phase: "failed", stopped: true,
                                            error: error.localizedDescription)
                    self.publishReport()
                    self.logger.error("Tunnel start failed: \(error.localizedDescription, privacy: .private)")
                    completion.finish(error)
                }
            }
        } catch {
            let failure = error as NSError
            logger.error("Tunnel start admission failed: \(failure.domain, privacy: .private) (\(failure.code, privacy: .public))")
            completion.finish(error)
        }
    }

    override func stopTunnel(with reason: NEProviderStopReason, completionHandler: @escaping () -> Void) {
        let completion = TunnelCompletion<Void> { _ in completionHandler() }
        guard let token = lifecycle.stop() else { completion.finish(()); return }
        publishReport()
        deadlines.asyncAfter(deadline: .now() + 15) {
            completion.finish((), before: {
                self.lifecycle.timeoutStop(token, "Tunnel stop timed out; Go worker has not confirmed completion",
                                           publish: { self.publishReport(matching: $0) })
            })
        }
        worker.async {
            let cleanup = self.closeCore()
            // Serialize the worker's terminal publication with the watchdog.
            self.deadlines.async {
                // Completion can end this process. A widget waits out the last moment of the stop.
                vpnReloadQuickControls()
                self.lifecycle.finishStop(token, cleanup: cleanup, completion: completion) { self.publishReport(matching: $0) }
            }
        }
    }

    /// Close only the explicitly held CommandServer. Its ordinary CloseService failure
    /// remains sticky and visible even after Go detaches its Instance reference.
    @discardableResult
    private func closeCore() -> TunnelCleanupStages {
        var coreClose = TunnelCleanupStages.CoreClose.notHeld
        if let pending = managedBootstrap {
            managedBootstrap = nil
            pending.completion.finish(tunnelError("Managed bootstrap was stopped before activation"))
        }
        runtimeRestartOwner?.revoke()
        measurement = nil
        stopTrafficMonitor()
        revokeTailnetWriter()
        platform.revokeNativeTun()
        if let commandServer {
            do {
                try commandServer.closeService()
                coreClose = .returned
            } catch {
                coreClose = .failed
                lifecycle.retainCleanupFailure(coreClose: "Core close failed: " + error.localizedDescription)
                logger.error("Core close failed: \(error.localizedDescription, privacy: .public)")
            }
            saveWidgetTraffic(from: commandServer)
            // The Go export preserves all original runs, including failed/reloaded
            // runs. Collect its immutable terminal before losing this exact handle.
            if let commandIdentity {
                lifecycle.retainTailscaleStoreScope(commandServer.exportTailscaleStoreRetirement(), identity: commandIdentity)
                lifecycle.retainTailscaleDirectoryScope(commandServer.exportTailscaleDirectoryRetirement(), identity: commandIdentity, terminal: true)
            }
            commandServer.close() // closes listener/OOM/power even if Start failed
        }
        commandServer = nil
        widgetTraffic = nil
        commandIdentity = nil
        runtimeRestartOwner = nil
        return TunnelCleanupStages(coreClose: coreClose, nativeReset: platform.reset())
    }

    private func startTrafficMonitor(identity: TunnelIdentity, generation: UInt64) {
        stopTrafficMonitor()
        guard let server = commandServer, let widgetTraffic else { return }
        let monitor = TunnelTrafficMonitor(queue: trafficQueue, lifecycle: lifecycle, identity: identity,
                                           generation: generation, lastWidgetCheckpoint: widgetTraffic.lastCheckpoint) { [weak self, weak server] in
            self?.worker.async { [weak self, weak server] in
                guard let self, let server, self.commandServer === server, let traffic = self.widgetTraffic,
                      TunnelTrafficWindow.now() - traffic.lastCheckpoint >= 60_000 else { return }
                self.saveWidgetTraffic(from: server)
            }
        }
        trafficMonitor = monitor
        monitor.start()
    }

    private func stopTrafficMonitor() {
        trafficMonitor?.stop()
        trafficMonitor = nil
    }

    private func widgetTrafficTotal(from server: LibboxCommandServer) -> VpnTrafficTotal? {
        guard let widgetTraffic, let status = server.readWidgetStatus(), status.trafficAvailable,
              status.uplinkTotal >= 0, status.downlinkTotal >= 0 else { return nil }
        return widgetTraffic.baseline.adding(VpnTrafficTotal(
            download: UInt64(status.downlinkTotal), upload: UInt64(status.uplinkTotal),
            cellular: UInt64(max(0, status.cellularTotal)),
            nonCellular: UInt64(max(0, status.nonCellularTotal)),
            connectionsSucceeded: UInt64(max(0, status.connectionsSucceeded)),
            connectionsFailed: UInt64(max(0, status.connectionsFailed))))
    }

    private func saveWidgetTraffic(from server: LibboxCommandServer) {
        guard let directory = widgetTraffic?.directory, let total = widgetTrafficTotal(from: server) else { return }
        total.write(in: directory)
        widgetTraffic?.lastCheckpoint = TunnelTrafficWindow.now()
    }

    /// Called by Go's RPC handler. Waiting here would deadlock against Go's service
    /// lock when worker calls back into StartOrReloadService. Success means accepted.
    func enqueueReload() throws {
        let token = try lifecycle.reload()
        publishReport()
        deadlines.asyncAfter(deadline: .now() + 35) {
            if self.lifecycle.timeout(token, "Accepted reload timed out; completion is unknown", expectedPhase: "reloadAccepted") {
                self.publishReport()
                self.cancelTunnelWithError(tunnelError("Tunnel reload timed out"))
            }
        }
        worker.async {
            do {
                guard self.lifecycle.accepts(token), let config = self.runtimeRestartOwner?.snapshot(),
                      let server = self.commandServer else { throw tunnelError("Tunnel reload was superseded") }
                self.stopTrafficMonitor()
                self.reasserting = true
                defer { self.reasserting = false }
                let cohort = try self.startRuntimeOwnedService(server, config: config, token: token, captureStoreCohort: true)
                if let commandIdentity = self.commandIdentity {
                    if let cohort {
                        let runs = TunnelReloadStoreRuns(generation: token, document: cohort, inputDigest: digest(config))
                        self.lifecycle.retainReloadStoreRuns(runs, identity: commandIdentity, token: token)
                    }
                    self.lifecycle.retainTailscaleStoreScope(server.exportTailscaleStoreRetirement(), identity: commandIdentity)
                    self.lifecycle.retainTailscaleDirectoryScope(server.exportTailscaleDirectoryRetirement(), identity: commandIdentity)
                }
                guard self.lifecycle.accepts(token) else { throw tunnelError("Tunnel reload finished after cancellation/timeout") }
                guard self.lifecycle.complete(token, phase: "running", stopped: false) else {
                    throw tunnelError("Tunnel reload ready publication was superseded")
                }
                if let identity = self.commandIdentity { self.startTrafficMonitor(identity: identity, generation: token) }
                self.publishReport()
            } catch {
                // Stop/timeout may already own the generation. Never cancel a successor.
                if self.lifecycle.complete(token, phase: "failed", stopped: nil, error: error.localizedDescription) {
                    if let server = self.commandServer { self.saveWidgetTraffic(from: server) }
                    self.publishReport()
                    self.cancelTunnelWithError(error)
                }
            }
        }
    }

    func settingsGeneration() -> UInt64 { lifecycle.currentGeneration() }
    func acceptsSettings(_ token: UInt64) -> Bool { lifecycle.accepts(token) }
    func publishSettings(_ token: UInt64, publication: () -> Bool) -> Bool {
        lifecycle.publishSettings(token, publication: publication)
    }
    func settingsTimedOut(_ token: UInt64, error: Error) {
        lifecycle.settingsUncertain(token, error.localizedDescription)
        publishReport()
        cancelTunnelWithError(error)
    }

    func nativeResetIncomplete(settingsGeneration: UInt64?, message: String) {
        if let settingsGeneration { lifecycle.settingsUncertain(settingsGeneration, message) }
        lifecycle.retainCleanupFailure(nativeReset: message)
        publishReport()
    }

    func logDebugMessage(_ message: String) { logger.debug("\(message, privacy: .private)") }

    override func handleAppMessage(_ messageData: Data, completionHandler: ((Data?) -> Void)?) {
        if messageData == Data("tls-fingerprints".utf8) {
            // Optional symbol permits old static libbox. Hash the containing
            // executable, never relabel an input archive hash as loaded bytes.
            guard let executable = Bundle.main.executableURL else { completionHandler?(nil); return }
            worker.async {
                do {
                    func digest() throws -> String {
                        let file = try FileHandle(forReadingFrom: executable)
                        defer { try? file.close() }
                        var hash = SHA256()
                        // Each read returns an autoreleased buffer; the worker queue never drains them
                        // mid-loop, and hashing the executable twice exceeds the extension memory limit.
                        while let bytes = try autoreleasepool(invoking: { try file.read(upToCount: 65536) }), !bytes.isEmpty {
                            hash.update(data: bytes)
                        }
                        return hash.finalize().map { String(format: "%02x", $0) }.joined()
                    }
                    let before = try digest()
                    var document: String?
                    if let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "LibboxTLSFingerprintCapabilities") {
                        // dlsym may resolve a same-named export in a different image.
                        // Bind this query to the final extension container; this is not
                        // a claim to hash relocated in-memory executable pages.
                        var image = Dl_info()
                        guard dladdr(symbol, &image) != 0, let name = image.dli_fname,
                              tlsCapabilityImageMatches(String(cString: name), executable: executable)
                        else { completionHandler?(nil); return }
                        typealias Query = @convention(c) (AutoreleasingUnsafeMutablePointer<NSError?>?) -> NSString?
                        let query = unsafeBitCast(symbol, to: Query.self)
                        var error: NSError?
                        document = query(&error) as String?
                        if error != nil { document = nil }
                    }
                    guard (document?.utf8.count ?? 0) <= 65536, before == (try digest())
                    else { completionHandler?(nil); return }
                    let reply: [String: Any] = ["document": document as Any? ?? NSNull(), "binarySha256": before]
                    completionHandler?(try JSONSerialization.data(withJSONObject: reply))
                } catch { completionHandler?(nil) }
            }
            return
        }
        if messageData == Data("traffic".utf8) {
            worker.async {
                guard let completionHandler else { return }
                let total = self.commandServer.flatMap { self.widgetTrafficTotal(from: $0) }
                completionHandler(total.flatMap { try? JSONEncoder().encode($0) })
            }
            return
        }
        if messageData != Data("status".utf8) {
            guard let object = try? JSONSerialization.jsonObject(with: messageData) as? [String: Any],
                  let command = object["command"] as? String,
                  let identity = identity(from: object) else { completionHandler?(nil); return }
            if ["bootstrapCapability", "preflightRuleChecks", "rebindManaged", "activateManaged"].contains(command) {
                worker.async { self.handleManagedBootstrap(command, object: object, identity: identity, reply: completionHandler) }
                return
            }
            if command == "applyTailnetRouteExclusions" {
                guard let nonce = object["observationNonce"] as? String, !nonce.isEmpty,
                      let generation = (object["extensionGeneration"] as? NSNumber)?.uint64Value,
                      let json = object["routeExclusions"] as? String, json.utf8.count <= 1024 * 1024,
                      let routes = try? JSONDecoder().decode(TailnetRouteExclusions.self, from: Data(json.utf8))
                else { completionHandler?(nil); return }
                let includeWriterScope = object["includeWriterScope"] as? Bool == true
                let deadline = DispatchTime.now() + 10
                worker.async {
                    guard DispatchTime.now() < deadline else { completionHandler?(nil); return }
                    self.applyTailnetRouteExclusions(routes, identity: identity, generation: generation,
                                                     nonce: nonce, includeWriterScope: includeWriterScope,
                                                     reply: completionHandler)
                }
                return
            }
            if command == "observeSession" {
                guard let nonce = object["observationNonce"] as? String, !nonce.isEmpty else {
                    completionHandler?(nil); return
                }
                let generation = (object["extensionGeneration"] as? NSNumber)?.uint64Value
                if object["includeMeasurement"] as? Bool == true {
                    worker.async {
                        self.observeMeasurement(identity: identity, nonce: nonce, expectedGeneration: generation,
                                                includeNetworkCanary: object["includeNetworkCanary"] as? Bool == true,
                                                reply: completionHandler)
                    }
                } else if object["includeWriterScope"] as? Bool == true {
                    worker.async {
                        guard self.refreshWriterScope(identity: identity) else { completionHandler?(nil); return }
                        let observation = self.lifecycle.observeSession(identity: identity, nonce: nonce, expectedGeneration: generation)
                        completionHandler?(observation.flatMap { try? JSONEncoder().encode($0) })
                    }
                } else {
                    let observation = lifecycle.observeSession(identity: identity, nonce: nonce, expectedGeneration: generation)
                    completionHandler?(observation.flatMap { try? JSONEncoder().encode($0) })
                }
                return
            }
            if command == "observeTrafficHistory" {
                guard messageData.count <= 4_096,
                      let nonce = object["observationNonce"] as? String, !nonce.isEmpty,
                      let generation = (object["extensionGeneration"] as? NSNumber)?.uint64Value
                else { completionHandler?(nil); return }
                let after = object["after"].flatMap { (raw) -> TunnelTrafficWindow.Cursor? in
                    guard let fields = raw as? [String: Any],
                          let epoch = fields["sourceEpoch"] as? String,
                          let sequence = fields["sequence"] as? NSNumber else { return nil }
                    return TunnelTrafficWindow.Cursor(sourceEpoch: epoch, sequence: sequence.uint64Value)
                }
                worker.async {
                    guard let monitor = self.trafficMonitor, monitor.identity == identity, monitor.generation == generation,
                          let result = monitor.read(nonce: nonce, after: after)
                    else { completionHandler?(nil); return }
                    completionHandler?(try? JSONEncoder().encode(result))
                }
                return
            }
            guard command == "prepareStop", let requestID = object["stopRequestID"] as? String else { completionHandler?(nil); return }
            if let nonce = object["observationNonce"] as? String {
                guard lifecycle.prepareStop(identity: identity, requestID: requestID, nonce: nonce,
                    expectedGeneration: (object["extensionGeneration"] as? NSNumber)?.uint64Value,
                    observation: { observation in
                        completionHandler?(observation.flatMap { try? JSONEncoder().encode($0) })
                    })
                else { completionHandler?(nil); return }
                publishReport()
                return // Completed by the actual normal Stop worker, never this ACK.
            }
            guard lifecycle.prepareStop(identity: identity, requestID: requestID) else { completionHandler?(nil); return }
            publishReport()
        }
        // The Go worker may be blocked; status is a lock-protected observation.
        completionHandler?(try? JSONEncoder().encode(lifecycle.report()))
    }

    private func observeMeasurement(identity: TunnelIdentity, nonce: String, expectedGeneration: UInt64?,
                                    includeNetworkCanary: Bool,
                                    reply: ((Data?) -> Void)?) {
        let generation = expectedGeneration ?? lifecycle.report().generation
        guard commandIdentity == identity, let server = commandServer, lifecycle.accepts(generation),
              let runtime = try? readRuntimeAdmission(server),
              let active = runtime.identity
        else { reply?(nil); return }
        let projection: TunnelMeasurement
        if var measurement, measurement.generation == generation, measurement.matches(runtime) {
            measurement.controlRevision = runtime.controlRevision
            if !includeNetworkCanary { measurement.networkCanary = nil }
            projection = measurement
        } else {
            guard let owner = runtimeRestartOwner,
                  let (hot, canary) = owner.observedReload(active, includeNetworkCanary: includeNetworkCanary)
            else { reply?(nil); return }
            let binding = measurement.flatMap { old -> TunnelMeasurementBinding? in
                guard old.generation == generation, old.incarnation == active.incarnation,
                      let original = owner.bootMeasurementFingerprint(),
                      let current = hot.bindingFingerprint,
                      original == current else { return nil }
                return old.binding
            }
            projection = TunnelMeasurement(generation: generation, capture: nil, binding: binding, hot: true,
                apiPort: hot.apiPort, probePort: hot.probePort, probePoolPorts: hot.probePoolPorts,
                incarnation: active.incarnation, appliedRevision: active.appliedRevision,
                effectiveDigest: active.effectiveDigest, controlRevision: runtime.controlRevision,
                networkCanary: canary)
        }
        guard let observed = runningObservation(identity, nonce: nonce, generation: generation)
        else { reply?(nil); return }
        reply?(try? JSONEncoder().encode(TunnelMeasurementObservation(
            observationNonce: observed.observationNonce, report: observed.report, measurement: projection)))
    }

    private func runningObservation(_ identity: TunnelIdentity, nonce: String, generation: UInt64) -> TunnelObservation? {
        guard let observation = lifecycle.observeSession(identity: identity, nonce: nonce, expectedGeneration: generation),
              observation.report.lifecycle == "running", observation.report.runtimeStopped == false,
              observation.report.stopSourceGeneration == nil, observation.report.uncertainSettingsGeneration == nil
        else { return nil }
        return observation
    }

    // Hot applies do not advance the NE generation. Read the original live
    // CommandServer on its worker rather than reusing the cold-start report.
    private func refreshWriterScope(identity: TunnelIdentity) -> Bool {
        guard commandIdentity == identity, let server = commandServer else { return false }
        lifecycle.retainTailscaleStoreScope(server.exportTailscaleStoreRetirement(), identity: identity)
        lifecycle.retainTailscaleDirectoryScope(server.exportTailscaleDirectoryRetirement(), identity: identity)
        return true
    }

    private func applyTailnetRouteExclusions(_ routes: TailnetRouteExclusions, identity: TunnelIdentity,
                                             generation: UInt64, nonce: String, includeWriterScope: Bool,
                                             reply: ((Data?) -> Void)?) {
        guard commandIdentity == identity, let server = commandServer else { reply?(nil); return }
        let current = { self.runningObservation(identity, nonce: nonce, generation: generation) != nil }
        do {
            let outcome: TunnelRouteProof
            if let writer = routes.writer {
                outcome = try changeTailnetWriter(writer, routes: routes, server: server,
                                                 generation: generation, ownerIsCurrent: current)
            } else if tailnetWriter == nil {
                outcome = try submitTailnetRoutes(routes, server: server, generation: generation,
                                                  bindHostSource: true, ownerIsCurrent: current).outcome
            } else {
                // One writer for a live provider. The host can only change its
                // admitted intent, never submit individual edits behind it.
                outcome = .retained
            }
            guard !includeWriterScope || refreshWriterScope(identity: identity),
                  let observed = runningObservation(identity, nonce: nonce, generation: generation) else { reply?(nil); return }
            reply?(try? JSONEncoder().encode(TunnelRouteObservation(
                observationNonce: observed.observationNonce, report: observed.report, routeOutcome: outcome)))
        } catch { reply?(nil) }
    }

    private func changeTailnetWriter(_ request: TailnetWriterRequest, routes: TailnetRouteExclusions,
                                     server: LibboxCommandServer, generation: UInt64,
                                     ownerIsCurrent: () -> Bool) throws -> TunnelRouteProof {
        guard ownerIsCurrent(), let sequence = UInt64(request.sequence), sequence > 0 else {
            throw tunnelError("The current Tailnet writer owner changed")
        }
        if request.action == "rebind" {
            guard let writer = tailnetWriter, writer.sequence == sequence, writer.generation == generation,
                  let admission = try? readRuntimeAdmission(server), let active = admission.identity,
                  active.incarnation == writer.incarnation, active.incarnation == routes.incarnation,
                  active.appliedRevision == routes.appliedRevision, active.effectiveDigest == routes.effectiveDigest,
                  admission.controlRevision == routes.controlRevision, ownerIsCurrent() else { return .retained }
            if writer.effectiveDigest != active.effectiveDigest || writer.handler?.live() != true {
                // FollowInstance can publish the first new roster before the
                // host's durable ACK. Resubscribe here for that graph's fresh
                // first frame rather than consuming the queued historical one.
                writer.stop()
                writer.effectiveDigest = active.effectiveDigest
                guard subscribeTailnetWriter(writer) else { return .retained }
            }
            return .applied
        }
        if request.action == "pause" {
            if let current = tailnetWriter {
                guard current.generation == generation, current.sequence == sequence else {
                    throw tunnelError("Tailnet writer generation changed")
                }
                let restore = TailnetRouteExclusions(incarnation: routes.incarnation,
                    appliedRevision: routes.appliedRevision, effectiveDigest: routes.effectiveDigest,
                    controlRevision: routes.controlRevision, expected: current.exclusions, target: routes.target,
                    source: nil, writer: nil)
                current.stop()
                let outcome = try submitTailnetRoutes(restore, server: server, generation: generation,
                                                       ownerIsCurrent: ownerIsCurrent).outcome
                if outcome == .applied { revokeTailnetWriter() }
                return outcome
            }
            revokedTailnetWriterSequence = max(revokedTailnetWriterSequence, sequence)
            return try submitTailnetRoutes(routes, server: server, generation: generation,
                                           ownerIsCurrent: ownerIsCurrent).outcome
        }
        guard request.action == "activate", tailnetWriter == nil, sequence > revokedTailnetWriterSequence,
              routes.source != nil,
              let json = request.planner, let planner = TailnetNativePlanner(Data(json.utf8)),
              Set(routes.expected) == Set(routes.target) else { return .retained }
        let submission = try submitTailnetRoutes(routes, server: server, generation: generation,
                                                  bindHostSource: true, ownerIsCurrent: ownerIsCurrent)
        guard submission.outcome == .applied, let proof = submission.localProof, ownerIsCurrent()
        else { return .retained }
        let directory = try sharedDirectory().resolvingSymlinksInPath().appendingPathComponent("tailnet-rules", isDirectory: true)
        let writer = TailnetRouteWriter(generation: generation, sequence: sequence, directory: directory, planner: planner,
                                        source: proof, incarnation: routes.incarnation,
                                        effectiveDigest: routes.effectiveDigest,
                                        exclusions: routes.expected)
        tailnetWriter = writer
        guard subscribeTailnetWriter(writer), ownerIsCurrent() else {
            revokeTailnetWriter()
            return .retained
        }
        return .applied
    }

    private func subscribeTailnetWriter(_ writer: TailnetRouteWriter) -> Bool {
        guard let client = LibboxNewStandaloneCommandClient() else { return false }
        let handler = TailnetStatusProjection(identities: writer.planner.identities, withdrawn: writer.withdrawn) { [weak self] handler in
            // Deliver outside the Go callback. Closing joins that callback.
            self?.worker.async { [weak self] in self?.writeTailnetFrame(handler) }
        }
        writer.subscription = try? client.subscribeTailscaleStatus(handler)
        guard writer.subscription != nil else { return false }
        writer.handler = handler
        return true
    }

    private func writeTailnetFrame(_ handler: TailnetStatusProjection) {
        guard let writer = tailnetWriter, writer.handler === handler, let server = commandServer,
              lifecycle.accepts(writer.generation) else { return }
        guard handler.live() else { writer.stop(); return }
        guard let (frame, withdrawalCount) = handler.take() else { return }
        let ownsGeneration = {
            self.tailnetWriter === writer && self.commandServer === server && self.lifecycle.accepts(writer.generation)
        }
        let current = {
            ownsGeneration() && handler.live(at: withdrawalCount)
        }
        do {
            guard let plan = try? writer.planner.prepare(frame) else {
                writer.planner.settle(confirmed: false)
                return
            }
            if plan.sources.isEmpty, plan.exclusions == writer.exclusions {
                writer.planner.settle(confirmed: true)
                return
            }
            guard let before = try? readRuntimeAdmission(server).identity else {
                writer.planner.settle(confirmed: false)
                return
            }
            guard current() else { writer.planner.settle(confirmed: false); return }
            guard !plan.sources.isEmpty, before.incarnation == writer.incarnation else {
                throw tunnelError("The original Tailnet route graph changed")
            }
            if before.effectiveDigest != writer.effectiveDigest {
                writer.planner.settle(confirmed: false)
                return // The host has not acknowledged/rebound this accepted graph.
            }
            var proposed = [String: String]()
            var previous = [String: String]()
            var writes = [(URL, Data, Data)]()
            var retainedBytes = 0
            for (tag, source) in plan.sources {
                let path = try writer.sourceURL(tag)
                let original = try writer.original(path)
                let previousDigest = digest(original)
                guard previousDigest == writer.sourceDigests[tag] else {
                    throw tunnelError("The accepted Tailnet source changed")
                }
                let candidate = Data(source.content.utf8)
                let nextDigest = digest(candidate)
                retainedBytes += original.count + candidate.count
                guard retainedBytes <= 2 * 1024 * 1024 else {
                    throw tunnelError("The Tailnet source transaction exceeds its byte bound")
                }
                previous[tag] = previousDigest
                proposed[tag] = nextDigest
                if source.write, nextDigest != previousDigest { writes.append((path, original, candidate)) }
            }
            let request = String(decoding: try JSONEncoder().encode(["tags": proposed.keys.sorted()]), as: UTF8.self)
            func acknowledge(_ digests: [String: String], wait: Bool,
                             owns: () -> Bool) throws -> TailnetRouteSourceProof? {
                let deadline = DispatchTime.now() + 3
                repeat {
                    guard owns() else { return nil }
                    var error: NSError?
                    let status = server.runtimeRuleSetStatus(request, error: &error)
                    if let error { throw error }
                    if let proof = TailnetRouteSourceProof.attest(Data(status.utf8), digests: digests,
                                                                  instance: writer.sourceInstance) { return proof }
                    guard wait, DispatchTime.now() < deadline else { return nil }
                    Thread.sleep(forTimeInterval: 0.05)
                } while owns()
                return nil
            }
            guard (try? acknowledge(previous, wait: false, owns: current)) != nil else {
                writer.planner.settle(confirmed: false)
                return // No writes. Reassess only on an actual new STATUS frame.
            }
            var written = 0
            var settingsMayHaveChanged = false
            do {
                for (path, original, candidate) in writes {
                    guard current(), try writer.original(path) == original else {
                        throw tunnelError("The exact Tailnet source was superseded before writing")
                    }
                    var result: Result<Void, Error>?
                    guard publishSettings(writer.generation, publication: {
                        result = Result { try candidate.write(to: path, options: .atomic) }
                        return true
                    }), let result else { throw tunnelError("Tailnet source writing was superseded") }
                    try result.get()
                    written += 1
                }
                guard let proof = try acknowledge(proposed, wait: !writes.isEmpty, owns: current),
                      let authority = try authenticatedTailnetRoutes(server, writer: writer,
                                                                     target: plan.exclusions, proof: proof),
                      current() else { throw tunnelError("The Core did not acknowledge the Tailnet update") }
                settingsMayHaveChanged = true
                let outcome = try submitTailnetRoutes(authority, server: server,
                                                      generation: writer.generation, ownerIsCurrent: current).outcome
                settingsMayHaveChanged = outcome == .applied
                guard outcome == .applied else { throw tunnelError("The original VPN routes were retained") }
            } catch {
                // Restore only our exact bytes while this Provider still owns
                // the original instance. A reset/Stop owns later publication.
                if written > 0 {
                    guard ownsGeneration(),
                          let active = try readRuntimeAdmission(server).identity,
                          active.incarnation == writer.incarnation,
                          active.effectiveDigest == writer.effectiveDigest else { throw error }
                    for (path, original, candidate) in writes.prefix(written).reversed() {
                        guard ownsGeneration(), try writer.original(path) == candidate else { throw error }
                        var result: Result<Void, Error>?
                        guard publishSettings(writer.generation, publication: {
                            result = Result { try original.write(to: path, options: .atomic) }
                            return true
                        }), let result else { throw error }
                        try result.get()
                    }
                    guard try acknowledge(previous, wait: true, owns: ownsGeneration) != nil else { throw error }
                }
                // No settings write or a confirmed retained table plus exact
                // file compensation keeps the subscription usable.
                writer.planner.settle(confirmed: false)
                if settingsMayHaveChanged { writer.stop() }
                logger.debug("Tailnet route publication was withheld: \(error.localizedDescription, privacy: .private)")
                return
            }
            writer.sourceDigests.merge(proposed) { _, new in new }
            writer.exclusions = plan.exclusions
            writer.planner.settle(confirmed: true)
        } catch {
            writer.planner.settle(confirmed: false)
            writer.stop()
            logger.error("Tailnet route publication stopped: \(error.localizedDescription, privacy: .private)")
        }
    }

    private func authenticatedTailnetRoutes(_ server: LibboxCommandServer, writer: TailnetRouteWriter,
                                            target: [String], proof: TailnetRouteSourceProof) throws -> TailnetRouteExclusions? {
        let runtime = try readRuntimeAdmission(server)
        guard let active = runtime.identity, active.incarnation == writer.incarnation,
              active.effectiveDigest == writer.effectiveDigest,
              proof.revision == nil || proof.revision == active.appliedRevision else { return nil }
        return TailnetRouteExclusions(incarnation: active.incarnation, appliedRevision: active.appliedRevision,
                                      effectiveDigest: active.effectiveDigest, controlRevision: runtime.controlRevision,
                                      expected: writer.exclusions, target: target, source: proof, writer: nil)
    }

    private func submitTailnetRoutes(_ routes: TailnetRouteExclusions, server: LibboxCommandServer,
                                     generation: UInt64, bindHostSource: Bool = false, ownerIsCurrent: () -> Bool)
        throws -> (outcome: TunnelRouteProof, localProof: TailnetRouteSourceProof?) {
        // Encode only the tags affected by this transaction, once. The same
        // source/graph predicate is used before installation and publication.
        let request = try routes.source.map { proof in
            try String(decoding: JSONEncoder().encode(["tags": proof.digests.keys.sorted()]), as: UTF8.self)
        }
        // The host API and this CommandServer have separate instance IDs.
        // Bind the host's evidence once, then pin the provider proof through publication.
        var localProof = bindHostSource ? nil : routes.source
        let outcome = try platform.updateTailnetRouteExclusions(routes, generation: generation) {
            guard commandServer === server, ownerIsCurrent() else { return false }
            if let source = routes.source, let request {
                var error: NSError?
                let document = server.runtimeRuleSetStatus(request, error: &error)
                guard error == nil else { return false }
                let status = Data(document.utf8)
                if let localProof {
                    guard localProof.matches(status) else { return false }
                } else {
                    guard let proof = source.bindToProvider(status, appliedRevision: routes.appliedRevision)
                    else { return false }
                    localProof = proof
                }
            }
            guard let runtime = try? readRuntimeAdmission(server), let active = runtime.identity,
                  ownerIsCurrent() else { return false }
            return active.incarnation == routes.incarnation && active.appliedRevision == routes.appliedRevision &&
                   active.effectiveDigest == routes.effectiveDigest && runtime.controlRevision == routes.controlRevision
        }
        return (outcome, outcome == .applied ? localProof : nil)
    }

    // Core can quote an identity or proposal in the error. Only the endpoint index
    // is needed for attribution, including in the persisted launch report.
    private static func endpointFailureSummary(_ message: String) -> String? {
        guard !message.isEmpty,
              let range = message.range(of: #"(?:initialize endpoint|decode config: endpoints)\[[0-9]+\]"#,
                                            options: .regularExpression) else { return nil }
        // Nested text is not evidence of the failing index.
        guard range.lowerBound == message.startIndex else { return "invalid endpoint configuration" }
        return "\(message[range]): invalid endpoint configuration"
    }

    /// Libbox checks each built-in rule set or optional endpoint alone. One
    /// bounded pass: a check left without budget is no conclusion.
    private func preflightRuleChecks(_ checks: [String], requestID: String) -> [[String: String]] {
        let deadline = DispatchTime.now() + .milliseconds(Self.ruleCheckBudgetMillis)
        return checks.enumerated().map { index, check in
            let now = DispatchTime.now()
            guard now < deadline,
                  let result = LibboxCheckConfigWithResult(check, "\(requestID):rule-check-\(index)",
                      min(Int64((deadline.uptimeNanoseconds - now.uptimeNanoseconds) / 1_000_000) + 1, 2000))
            else { return ["validation": "NotRun", "validationError": ""] }
            let message: String = result.getValidationError()
            return ["validation": result.getValidation(), "validationError": Self.endpointFailureSummary(message) ?? message]
        }
    }
    private static let ruleCheckBudgetMillis = 4000

    /// The host already rewrote this run's intent under the admission lock.
    /// Only the exact pending, never-activated start takes the new digest.
    private func rebindManaged(_ pending: ManagedBootstrap, digest: String?, nonce: String) -> Data? {
        guard let digest, digest.utf8.count == 64,
              let configuration = protocolConfiguration as? NETunnelProviderProtocol,
              let profile = identity(from: configuration.providerConfiguration) else { return nil }
        let next = TunnelIdentity(sessionID: pending.identity.sessionID, requestID: pending.identity.requestID,
                                  configDigest: digest)
        do {
            let directory = try sharedDirectory()
            let descriptor = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            guard descriptor >= 0 else { return nil }
            defer { Darwin.close(descriptor) }
            guard flock(descriptor, LOCK_EX | LOCK_NB) == 0 else { return nil }
            let intent = try JSONDecoder().decode(TunnelStartIntentRecord.self,
                from: Data(contentsOf: directory.appendingPathComponent("vpn-preference-intent.json")))
            guard intent.authorizesRebind(profile: profile, from: pending.identity, to: next) else { return nil }
            reportLock.lock(); defer { reportLock.unlock() }
            guard let reportURL,
                  try lifecycle.rebind(pending.token, from: pending.identity, to: next, publish: { try $0.write(to: reportURL) })
            else { return nil }
            managedBootstrap = (next, pending.token, pending.ownerNonce, pending.completion, pending.failedStopRecovery)
            commandIdentity = next
            guard let observation = lifecycle.observeSession(identity: next, nonce: nonce, expectedGeneration: pending.token)
            else { return nil }
            return try JSONEncoder().encode(observation)
        } catch { return nil }
    }

    private struct TunnelRouteObservation: Encodable {
        let observationNonce: String
        let report: TunnelReport
        let routeOutcome: TunnelRouteProof
    }

    private func directoryCapability(_ server: LibboxCommandServer) -> [String: Any]? {
        try? JSONSerialization.jsonObject(with: Data(server.exportTailscaleDirectoryCapability().utf8)) as? [String: Any]
    }

    /// Runs only on the original worker, which also owns Start/Stop/CommandServer.
    private func handleManagedBootstrap(_ command: String, object: [String: Any], identity: TunnelIdentity,
                                        reply: ((Data?) -> Void)?) {
        guard let pending = managedBootstrap, pending.identity == identity, commandIdentity == identity,
              lifecycle.accepts(pending.token), let server = commandServer,
              let nonce = object["observationNonce"] as? String, !nonce.isEmpty,
              let capability = directoryCapability(server),
              capability["ownerNonce"] as? String == pending.ownerNonce else { reply?(nil); return }
        if command == "bootstrapCapability" {
            let response: [String: Any] = ["contractVersion": "polaris-ios-g4-bootstrap-v1",
                "identity": ["sessionID": identity.sessionID, "requestID": identity.requestID, "configDigest": identity.configDigest],
                "extensionGeneration": pending.token, "observationNonce": nonce, "capability": capability]
            reply?(try? JSONSerialization.data(withJSONObject: response)); return
        }
        guard object["ownerNonce"] as? String == pending.ownerNonce,
              (object["extensionGeneration"] as? NSNumber)?.uint64Value == pending.token else { reply?(nil); return }
        if command == "preflightRuleChecks" {
            guard let checks = object["ruleChecks"] as? [String], !checks.isEmpty else { reply?(nil); return }
            let response: [String: Any] = ["observationNonce": nonce,
                "results": preflightRuleChecks(checks, requestID: identity.requestID)]
            reply?(try? JSONSerialization.data(withJSONObject: response)); return
        }
        if command == "rebindManaged" {
            reply?(rebindManaged(pending, digest: object["rebindConfigDigest"] as? String, nonce: nonce)); return
        }
        guard let expectedSource = object["sourceIdentity"] as? String,
              capability["sourceIdentity"] as? String == expectedSource,
              capability["participating"] as? Bool == true,
              let config = object["configContent"] as? String, !config.isEmpty,
              digest(config) == identity.configDigest else { reply?(nil); return }
        // Claim this one-shot activation before crossing into Go. A failed
        // Stop successor must claim while the durable intents are still exact.
        if let recovery = pending.failedStopRecovery {
            do {
                let directory = try sharedDirectory()
                let descriptor = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
                guard descriptor >= 0 else { reply?(nil); return }
                defer { Darwin.close(descriptor) }
                guard flock(descriptor, LOCK_EX | LOCK_NB) == 0 else { reply?(nil); return }
                let bytes = try Data(contentsOf: directory.appendingPathComponent("vpn-preference-intent.json"))
                let preference = try JSONSerialization.jsonObject(with: bytes) as? [String: Any]
                guard try recovery.permitsActivation(in: directory, preference: preference, run: identity.fields),
                      lifecycle.accepts(pending.token), lifecycle.report().operationRequestID == identity.requestID
                else { reply?(nil); return }
                managedBootstrap = nil
            } catch { reply?(nil); return }
        } else { managedBootstrap = nil }
        if let directory = try? sharedDirectory() { VpnQuickStart.forgetConfirmation(in: directory) }
        activateManaged(pending, server: server,
                        VpnQuickStart(sourceIdentity: expectedSource, configContent: config,
                                      measurementCapture: object["measurementCapture"] as? String),
                        nonce: nonce, reply: reply)
    }

    private func activateManaged(_ pending: ManagedBootstrap, server: LibboxCommandServer, _ start: VpnQuickStart,
                                 nonce: String, reply: ((Data?) -> Void)?) {
        let identity = pending.identity
        do {
            try server.activateTailscaleDirectoryDomain(pending.ownerNonce, expectedSourceIdentity: start.sourceIdentity)
            guard lifecycle.accepts(pending.token) else { throw tunnelError("Managed activation was superseded") }
            let cohort = try startRuntimeOwnedService(server, config: start.configContent, token: pending.token, captureStoreCohort: true,
                measurementCapture: TunnelMeasurementCapture.decode(start.measurementCapture))
            guard lifecycle.accepts(pending.token) else { throw tunnelError("Managed activation returned after timeout/Stop") }
            if let cohort, !lifecycle.retainManagedColdStoreCohort(cohort, identity: identity, token: pending.token) {
                throw tunnelError("Managed cold census lost its start generation")
            }
            lifecycle.retainTailscaleStoreScope(server.exportTailscaleStoreRetirement(), identity: identity)
            lifecycle.retainTailscaleDirectoryScope(server.exportTailscaleDirectoryRetirement(), identity: identity)
            guard lifecycle.complete(pending.token, phase: "running", stopped: false),
                  let observation = lifecycle.observeSession(identity: identity, nonce: nonce, expectedGeneration: pending.token) else {
                throw tunnelError("Managed activation lost its original generation")
            }
            startTrafficMonitor(identity: identity, generation: pending.token)
            publishReport()
            // Real tunnel settings were applied by StartOrReloadService. Only now
            // may NE and the host observe successful original Start completion.
            pending.completion.finish(nil)
            reply?(try? JSONEncoder().encode(observation))
            if let directory = try? sharedDirectory() { runtimeRestartOwner?.retainQuickStart(start, in: directory) }
            vpnReloadQuickControls()
        } catch { failManaged(pending, error, nonce: nonce, reply: reply) }
    }

    private func failManaged(_ pending: ManagedBootstrap, _ error: Error, nonce: String, reply: ((Data?) -> Void)?) {
        closeCore()
        lifecycle.complete(pending.token, phase: "failed", stopped: true, error: error.localizedDescription)
        publishReport()
        let failure = lifecycle.observeSession(identity: pending.identity, nonce: nonce, expectedGeneration: pending.token)
        reply?(failure.flatMap { try? JSONEncoder().encode($0) })
        vpnReloadQuickControls()
        pending.completion.finish(error)
    }

    override func sleep(completionHandler: @escaping () -> Void) {
        let completion = TunnelCompletion<Void> { _ in completionHandler() }
        deadlines.asyncAfter(deadline: .now() + 2) { completion.finish(()) }
        worker.async {
            self.commandServer?.recordScreenState(false)
            self.commandServer?.pause()
            completion.finish(())
        }
    }
    override func wake() {
        worker.async {
            self.commandServer?.recordScreenState(true)
            // Go Wake() only clears the pause on Android. iOS needs WakeNow().
            self.commandServer?.wakeNow()
        }
    }

    /// One callback owner per native instance. Never dispatch-sync a Go callback
    /// onto worker: Close on worker joins that same persistence callback.
    @discardableResult
    private func startRuntimeOwnedService(_ server: LibboxCommandServer, config: String, token: UInt64,
                                          captureStoreCohort: Bool = false,
                                          measurementCapture: TunnelMeasurementCapture? = nil) throws -> String? {
        let quickStart = runtimeRestartOwner?.revoke()
        measurement = nil
        revokeTailnetWriter()
        let owner = TunnelRuntimeRestartOwner(config: config, lifecycle: lifecycle, token: token, quickStart: quickStart)
        runtimeRestartOwner = owner
        do {
            let cohort: String?
            let options = LibboxOverrideOptions()
            let startSelector = NSSelectorFromString("startOrReloadServiceWithTailscaleStartup:options:handler:error:")
            if captureStoreCohort && server.responds(to: startSelector) {
                // The optional gomobile method returns an autoreleased NSString
                // and takes an NSError out pointer (see the generated ObjC ABI).
                // A present method is invoked once, even when it fails.
                guard let method = class_getInstanceMethod(type(of: server), startSelector),
                      method_getNumberOfArguments(method) == 6 else {
                    throw tunnelError("Original Store census ABI differs")
                }
                typealias Start = @convention(c) (AnyObject, Selector, NSString, AnyObject, AnyObject,
                    AutoreleasingUnsafeMutablePointer<NSError?>?) -> Unmanaged<NSString>?
                let start = unsafeBitCast(method_getImplementation(method), to: Start.self)
                var error: NSError?
                let document = start(server, startSelector, config as NSString, options, owner, &error)
                if let error { throw error }
                guard let document else { throw tunnelError("Original Store census is absent") }
                cohort = document.takeUnretainedValue() as String
            } else {
                try server.startOrReloadService(withRetryableRuntimePersistence: config, options: options, handler: owner)
                cohort = nil
            }
            guard lifecycle.accepts(token), commandServer === server, runtimeRestartOwner === owner else {
                throw tunnelError("Runtime protocol query lost its native owner")
            }
            let admission = try readRuntimeAdmission(server)
            guard lifecycle.accepts(token), commandServer === server, runtimeRestartOwner === owner else {
                throw tunnelError("Runtime protocol response lost its native owner")
            }
            try owner.bindRuntimeAdmission(admission)
            guard lifecycle.admitRuntimeProtocol(token, admission: admission) else {
                throw tunnelError("Runtime protocol admission was superseded")
            }
            if let measurementCapture, let active = admission.identity {
                let binding = measurementCapture.binding
                measurement = TunnelMeasurement(generation: token,
                    capture: binding == nil ? measurementCapture : nil, binding: binding, hot: nil,
                    apiPort: binding.map { _ in measurementCapture.apiPort },
                    probePort: binding.map { _ in measurementCapture.probePort },
                    probePoolPorts: binding.flatMap { _ in measurementCapture.probePoolPorts },
                    incarnation: active.incarnation, appliedRevision: active.appliedRevision,
                    effectiveDigest: active.effectiveDigest, controlRevision: admission.controlRevision,
                    networkCanary: measurementCapture.networkCanary)
                if binding != nil { owner.captureBootMeasurement(config, effectiveDigest: active.effectiveDigest) }
            } else if let active = admission.identity, let hot = TunnelHotMeasurement.decode(config) {
                // A graph retained after a hot apply, or too large for a capture, still names its ports.
                measurement = TunnelMeasurement(generation: token, capture: nil, binding: nil, hot: true,
                    apiPort: hot.apiPort, probePort: hot.probePort, probePoolPorts: hot.probePoolPorts,
                    incarnation: active.incarnation, appliedRevision: active.appliedRevision,
                    effectiveDigest: active.effectiveDigest, controlRevision: admission.controlRevision, networkCanary: nil)
            }
            return cohort
        } catch {
            owner.revoke()
            if let summary = Self.endpointFailureSummary(error.localizedDescription) {
                throw tunnelError(summary)
            }
            throw error
        }
    }

    private func readRuntimeAdmission(_ server: LibboxCommandServer) throws -> TunnelRuntimeAdmission {
        #if arch(arm64)
        // Go (string, error) uses the generated NSString and NSErrorPointer interface.
        var capabilityError: NSError?
        let document = server.runtimeCapabilities(&capabilityError)
        if let capabilityError { throw capabilityError }
        return try TunnelRuntimeAdmission.decode(document, platform: "ios/arm64")
        #else
        throw tunnelError("Unsupported iOS runtime build target")
        #endif
    }

    private func revokeTailnetWriter() {
        let previous = tailnetWriter
        tailnetWriter = nil
        if let previous { revokedTailnetWriterSequence = max(revokedTailnetWriterSequence, previous.sequence) }
        previous?.stop()
    }

    private func sharedDirectory() throws -> URL {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String,
              let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
        else { throw tunnelError("App Group is unavailable; sign both iOS targets with the same group") }
        return try vpnAppGroupStorageDirectory(in: container, create: true)
    }
    /// Serialize the inbox read and first report across providers. This lock
    /// covers only local admission, never NE callbacks or Go work.
    private func admitStart(_ requested: TunnelIdentity?, profile: TunnelIdentity, directory: URL, managed: Bool) throws
        -> (run: TunnelIdentity, token: UInt64, VpnFailedStopRecovery?, VpnQuickStart?) {
        let descriptor = open(directory.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        defer { if descriptor >= 0 { Darwin.close(descriptor) } }
        let locked = descriptor >= 0 && flock(descriptor, LOCK_EX | LOCK_NB) == 0
        guard locked || errno != EWOULDBLOCK else { throw tunnelError("Another provider is admitting a start") }
        let intentURL = directory.appendingPathComponent("vpn-preference-intent.json")
        var intentBytes = try Data(contentsOf: intentURL)
        var quickStart: VpnQuickStart?
        var unadmittedQuickIntent: Data?
        // A quick start that fails before its first report never existed for the App.
        defer { if let unadmittedQuickIntent { try? Self.writeIntent(unadmittedQuickIntent, to: intentURL) } }
        if requested == nil {
            guard locked else { throw tunnelError("The tunnel start could not be serialized") }
            let quick = try vpnQuickStart(in: directory, profile: profile.fields)
            unadmittedQuickIntent = intentBytes
            intentBytes = try JSONSerialization.data(withJSONObject: quick.intent)
            try Self.writeIntent(intentBytes, to: intentURL)
            quickStart = quick.start
        }
        let intent = try JSONDecoder().decode(TunnelStartIntentRecord.self, from: intentBytes)
        let run = requested ?? intent.runIdentity
        guard intent.authorizes(profile: profile, run: run),
              locked || intent.predecessorReportDigest == nil else {
            throw tunnelError("The tunnel start request is no longer the submitted run for this profile")
        }
        let url = directory.appendingPathComponent("tunnel-lifecycle.json")
        reportLock.lock(); defer { reportLock.unlock() }
        let witnessPath = directory.appendingPathComponent(TunnelProviderWitness.leafName).path
        var predecessor: TunnelProviderWitness?
        var failedStopRecovery: VpnFailedStopRecovery?
        var legacy: (proof: VpnLegacyRecoveryProof, previous: VpnLegacyRecoveryProof.Report)?
        do {
            let bytes = try Data(contentsOf: url)
            guard let previous = try JSONSerialization.jsonObject(with: bytes) as? [String: Any] else {
                throw tunnelError("The previous tunnel lifecycle report is unreadable")
            }
            if (previous["identity"] as? [String: Any])?["requestID"] as? String == run.requestID {
                throw tunnelError("This tunnel start request has already been received")
            }
            if let expected = intent.predecessorReportDigest {
                guard digest(bytes) == expected else {
                    throw tunnelError("The predecessor report changed before recovery")
                }
                if intent.legacyRecovery == true {
                    let previousClaim = intent.legacyPreviousClaim.flatMap { VpnLegacyRecoveryBinding.Identity($0.fields) }
                    guard managed, let reported = previous["identity"] as? [String: Any],
                          let reportedRun = VpnLegacyRecoveryBinding.Identity(reported),
                          let proof = try VpnLegacyRecoveryStore.read(),
                          proof.binding.profile == VpnLegacyRecoveryBinding.Identity(profile.fields),
                          intent.legacyPreviousClaim == nil || previousClaim != nil,
                          proof.matchesIntent(current: nil, previousClaim: previousClaim),
                          proof.permits(proof.binding, tick: VpnLegacyRecoveryStore.tick()),
                          try vpnRecoveryStopsClear(in: directory, for: [proof.binding.run.fields, reported, run.fields]) else {
                        throw tunnelError("The legacy predecessor no longer qualifies for recovery")
                    }
                    let point = VpnLegacyRecoveryProof.Report(run: reportedRun, digest: expected)
                    let original = VpnLegacyRecoveryBinding(profile: profile.fields, predecessor: reported,
                                                           report: previous, digest: expected)
                    guard proof.matches(point, original: original) else {
                        throw tunnelError("The registered legacy report changed before recovery")
                    }
                    legacy = (proof, point)
                } else {
                    if previous["stopSourceGeneration"] != nil || previous["lifecycle"] as? String == "uncertain" {
                        guard managed,
                              let recovery = VpnFailedStopRecovery(report: previous, reportDigest: expected, directory: directory),
                              try recovery.permitsActivation(in: directory,
                                  preference: JSONSerialization.jsonObject(with: intentBytes) as? [String: Any],
                                  run: run.fields) else {
                            throw tunnelError("The failed predecessor Stop no longer qualifies for recovery")
                        }
                        failedStopRecovery = recovery
                    } else if previous["lifecycle"] as? String == "failed" {
                        guard managed, let reported = previous["identity"] as? [String: Any],
                              vpnFailedStartHasEmptyInventory(identity: reported, report: previous),
                              try vpnRecoveryStopsClear(in: directory, for: [reported, run.fields]) else {
                            throw tunnelError("The failed predecessor no longer qualifies for recovery")
                        }
                    }
                    guard let recorded = previous["providerWitness"] as? [String: Any],
                          let witness = try? JSONDecoder().decode(
                            TunnelProviderWitness.self, from: JSONSerialization.data(withJSONObject: recorded)) else {
                        throw tunnelError("The predecessor report changed before recovery")
                    }
                    predecessor = witness
                }
            }
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile && intent.predecessorReportDigest == nil {}

        let publish: ((TunnelReport) throws -> Void)? = predecessor == nil && legacy == nil && quickStart == nil ? nil : { report in
            do {
                if let legacy {
                    guard report.providerWitness != nil, let successor = VpnLegacyRecoveryBinding.Identity(run.fields) else {
                        throw tunnelError("The successor process witness is unavailable")
                    }
                    let bytes = try JSONEncoder().encode(report)
                    let claim = VpnLegacyRecoveryProof.Claim(firstReport: .init(run: successor, digest: digest(bytes)),
                                                              predecessorReport: legacy.previous)
                    // Reserve against this exact Start before publishing. A retained
                    // reservation proves Go could not have run, even if its first report exists.
                    try VpnLegacyRecoveryStore.reserve(legacy.proof, for: claim)
                    try bytes.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
                    vpnPostStatusNotification()
                    try VpnLegacyRecoveryStore.consume()
                } else {
                    try report.write(to: url)
                }
            }
            catch { self.reportURL = nil; throw error }
        }
        let token = try lifecycle.start(run, witness: locked ? Self.startWitness(at: witnessPath, predecessor: predecessor) : nil,
                                        publish: publish)
        if publish == nil {
            // Ordinary Start may publish from a later callback.
            do { try lifecycle.report().write(to: url) }
            catch { logger.error("Tunnel lifecycle report could not be saved: \(error.localizedDescription, privacy: .public)") }
        }
        self.reportURL = url
        unadmittedQuickIntent = nil
        return (run, token, failedStopRecovery, quickStart)
    }

    private static func writeIntent(_ bytes: Data, to url: URL) throws {
        try bytes.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    private static func startWitness(at path: String, predecessor: TunnelProviderWitness?) throws -> TunnelProviderWitness? {
        guard let predecessor else { return currentWitness(at: path) }
        guard predecessor.hasNoReaders(at: path), let witness = currentWitness(at: path, matching: predecessor) else {
            throw tunnelError("The predecessor process exit could not be confirmed at Start")
        }
        return witness
    }

    /// A process that starts a tunnel retains its reader until it exits.
    /// An older healthy stopped process can only make recovery wait.
    private static func currentWitness(at path: String, matching expected: TunnelProviderWitness? = nil) -> TunnelProviderWitness? {
        witnessLock.lock(); defer { witnessLock.unlock() }
        var info = stat()
        if let current = processWitness {
            guard (expected == nil || expected == current.identity),
                  fstat(current.descriptor, &info) == 0, TunnelProviderWitness.from(info) == current.identity,
                  TunnelProviderWitness.at(path) == current.identity else { return nil }
            return current.identity
        }
        if expected == nil, mkfifo(path, 0o600) != 0, errno != EEXIST { return nil }
        guard let witness = TunnelProviderWitness.at(path), expected == nil || expected == witness else { return nil }
        let descriptor = open(path, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC)
        guard descriptor >= 0 else { return nil }
        guard fstat(descriptor, &info) == 0, TunnelProviderWitness.from(info) == witness,
              TunnelProviderWitness.at(path) == witness else {
            Darwin.close(descriptor)
            return nil
        }
        processWitness = (descriptor, witness)
        return witness
    }

    @discardableResult
    private func publishReport(matching expected: TunnelReport? = nil) -> TunnelReport? {
        reportLock.lock(); defer { reportLock.unlock() }
        guard let reportURL else { return nil }
        // Read the latest matching state while holding the publication lock. A
        // same-generation settings failure may already have reached the report.
        let report: TunnelReport? = if let expected { lifecycle.report(matching: expected) } else { lifecycle.report() }
        guard let report else { return nil }
        do {
            try report.write(to: reportURL)
            return report
        } catch {
            logger.error("Tunnel lifecycle report could not be saved: \(error.localizedDescription, privacy: .public)")
            return nil
        }
    }
}

private func identity(from values: [String: Any]?) -> TunnelIdentity? {
    guard let sessionID = values?["sessionID"] as? String,
          let requestID = values?["requestID"] as? String,
          let configDigest = values?["configDigest"] as? String,
          !sessionID.isEmpty, !requestID.isEmpty, !configDigest.isEmpty else { return nil }
    return TunnelIdentity(sessionID: sessionID, requestID: requestID, configDigest: configDigest)
}
private func digest(_ config: String) -> String {
    digest(Data(config.utf8))
}
private func digest(_ data: Data) -> String {
    SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
}
func tunnelError(_ message: String) -> NSError {
    NSError(domain: "PolarisPacketTunnel", code: 1, userInfo: [NSLocalizedDescriptionKey: message])
}

private struct TunnelMeasurement: Encodable {
    let generation: UInt64
    let capture: TunnelMeasurementCapture?
    let binding: TunnelMeasurementBinding?
    let hot: Bool?
    let apiPort: UInt16?
    let probePort: UInt16?
    let probePoolPorts: [UInt16]?
    let incarnation: String
    let appliedRevision: String
    let effectiveDigest: String
    var controlRevision: String
    var networkCanary: TunnelObservedCanary?

    func matches(_ runtime: TunnelRuntimeAdmission) -> Bool {
        guard let active = runtime.identity else { return false }
        return active.incarnation == incarnation && active.appliedRevision == appliedRevision &&
            active.effectiveDigest == effectiveDigest
    }
}

private struct TunnelMeasurementObservation: Encodable {
    let observationNonce: String
    let report: TunnelReport
    let measurement: TunnelMeasurement
}

/// This acknowledges the current provider's reload source only. The kernel keeps
/// regeneration persistence pending until Rust separately proves authoritative D.
/// No shared-profile file or byte-exact crash-replay guarantee is introduced.
private final class TunnelRuntimeRestartOwner: NSObject, LibboxRuntimePersistenceHandlerProtocol {
    private let lock = NSLock()
    private let lifecycle: TunnelLifecycle
    private let token: UInt64
    private var content: String
    private var revoked = false
    private var incarnation: String?
    private var admittedIncarnation: String?
    private var revision: Int64 = -1
    private var effectiveDigest: String?
    private var reloadMeasurement: TunnelHotMeasurement?
    private var reloadCanary: (digest: String, value: TunnelObservedCanary?)?
    private var bootFingerprint: SHA256.Digest?
    typealias QuickStart = (start: VpnQuickStart, directory: URL)
    private var quickStart: QuickStart?

    init(config: String, lifecycle: TunnelLifecycle, token: UInt64, quickStart: QuickStart?) {
        self.content = config
        self.lifecycle = lifecycle
        self.token = token
        self.quickStart = quickStart
    }

    func retainQuickStart(_ start: VpnQuickStart, in directory: URL) {
        lock.lock(); defer { lock.unlock() }
        guard !revoked else { return }
        quickStart = (start, directory)
        // A hot apply can already have replaced the activated configuration.
        if content == start.configContent { start.write(in: directory) } else { retainContentLocked() }
    }

    private func retainContentLocked() {
        guard let quickStart else { return }
        VpnQuickStart(sourceIdentity: quickStart.start.sourceIdentity, configContent: content, measurementCapture: nil)
            .write(in: quickStart.directory)
    }

    func runtimePersistenceMode() -> String { "app_authoritative_regeneration" }

    func snapshot() -> String? {
        lock.lock(); defer { lock.unlock() }
        return revoked ? nil : content
    }

    func observedReload(_ active: TunnelRuntimeAdmission.Identity, includeNetworkCanary: Bool)
        -> (TunnelHotMeasurement, TunnelObservedCanary?)? {
        func matchesActive() -> Bool {
            !revoked && incarnation == active.incarnation && effectiveDigest == active.effectiveDigest &&
                revision >= 0 && String(revision) == active.appliedRevision
        }
        lock.lock()
        guard matchesActive(), let measurement = reloadMeasurement else { lock.unlock(); return nil }
        if !includeNetworkCanary { lock.unlock(); return (measurement, nil) }
        if let cached = reloadCanary, cached.digest == active.effectiveDigest {
            lock.unlock()
            return (measurement, cached.value)
        }
        let graph = content
        lock.unlock()
        // This copy/parse runs once on demand per graph and outside the reload lock.
        let canary = graph.utf8.count <= 16 * 1024 * 1024 ? TunnelObservedCanary.fromActiveGraph(Data(graph.utf8)) : nil
        lock.lock(); defer { lock.unlock() }
        guard matchesActive() else { return nil }
        reloadCanary = (active.effectiveDigest, canary)
        return (measurement, canary)
    }

    func bootMeasurementFingerprint() -> SHA256.Digest? {
        lock.lock(); defer { lock.unlock() }
        return revoked ? nil : bootFingerprint
    }

    // Only optional cross-graph node identity needs this extra parse. Boot
    // readiness and all reads of the initial graph can proceed independently.
    func captureBootMeasurement(_ config: String, effectiveDigest: String) {
        #if arch(arm64)
        guard config.utf8.count <= TunnelMeasurementCapture.maximumBytes else { return }
        DispatchQueue.global(qos: .utility).async { [weak self] in
            var error: NSError?
            guard let formatted = LibboxFormatConfig(config, &error), error == nil,
                  let measurement = TunnelHotMeasurement.attestedBoot(formatted.value, effectiveDigest: effectiveDigest),
                  let self else { return }
            self.lock.lock(); defer { self.lock.unlock() }
            if !self.revoked { self.bootFingerprint = measurement.bindingFingerprint }
        }
        #endif
    }

    /// A reload's next owner keeps retaining for the same activation.
    @discardableResult
    func revoke() -> QuickStart? { lock.lock(); defer { lock.unlock() }; revoked = true; return quickStart }

    func bindRuntimeAdmission(_ admission: TunnelRuntimeAdmission) throws {
        lock.lock(); defer { lock.unlock() }
        guard !revoked, lifecycle.accepts(token) else { throw tunnelError("Runtime admission owner was superseded") }
        admittedIncarnation = admission.identity?.incarnation
    }

    func persistRuntimeConfiguration(_ incarnation: String?, revision: Int64,
                                     effectiveDigest: String?, configContent: String?) throws {
        guard let incarnation, !incarnation.isEmpty, revision >= 0,
              let effectiveDigest, let configContent, !configContent.isEmpty else {
            throw tunnelError("Runtime reload receipt identity is invalid")
        }
        let bytes = Data(configContent.utf8)
        guard digest(bytes) == effectiveDigest else {
            throw tunnelError("Runtime reload receipt identity is invalid")
        }
        let measurement = TunnelHotMeasurement.decode(bytes)
        lock.lock(); defer { lock.unlock() }
        guard !revoked, self.incarnation == nil || self.incarnation == incarnation,
              admittedIncarnation == incarnation, revision >= self.revision,
              revision != self.revision || self.effectiveDigest == effectiveDigest else {
            throw tunnelError("Runtime reload receipt belongs to a stale owner")
        }
        guard lifecycle.publishSettings(token, publication: {
            self.incarnation = incarnation
            self.revision = revision
            self.effectiveDigest = effectiveDigest
            self.content = configContent
            self.reloadMeasurement = measurement
            return true
        }) else { throw tunnelError("Runtime reload owner was superseded") }
        retainContentLocked()
    }
}
