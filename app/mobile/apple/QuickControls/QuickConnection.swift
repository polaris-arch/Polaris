import AppIntents
import NetworkExtension

enum QuickState { case connected, connecting, disconnecting, disconnected, needsApp }

struct QuickSnapshot {
    let state: QuickState
    var connectedAt: Date?
    var node: String?
    /// What is selected instead of a node: `auto`, `direct` or `block`.
    var exit: String?
    /// `smart`, `global` or `direct`. Nil before anything was saved.
    var routing: String?
    var traffic: VpnTrafficTotal?
    var lastStartFailed = false
}

/// What a widget or control may show, and the one system VPN profile it may start or stop.
enum QuickConnection {
    /// Written by `quick_connect.rs`.
    private struct Choice: Decodable {
        let node: String?
        let exit: String?
        let proxyMode: String
    }

    /// What the connection uses, when that differs from the saved choice around it.
    private struct Running: Decodable { let running: Choice? }

    static func snapshot() async -> QuickSnapshot {
        guard let manager = try? await manager() else { return snapshot(.needsApp) }
        // Timelines are reloaded while NE is still finishing the change that asked for it.
        let status = await settle(manager.connection, seconds: 4) { $0 != .connecting && $0 != .disconnecting }
        let state: QuickState
        var lastStartFailed = false
        switch status {
        case .connected, .reasserting: state = .connected
        case .connecting: state = .connecting
        case .disconnecting: state = .disconnecting
        default:
            let failure = try? vpnLastStartFailed(in: directory())
            lastStartFailed = failure == true
            state = (try? checkStart(manager)) != nil && failure == false ? .disconnected : .needsApp
        }
        var snapshot = snapshot(state)
        snapshot.lastStartFailed = lastStartFailed
        if state == .connected {
            snapshot.connectedAt = manager.connection.connectedDate
            // The file is up to a minute behind the provider.
            snapshot.traffic = await traffic(manager.connection) ?? snapshot.traffic ?? VpnTrafficTotal()
        }
        return snapshot
    }

    /// Without a connection, the saved choice is what the next one will use.
    private static func snapshot(_ state: QuickState) -> QuickSnapshot {
        var snapshot = QuickSnapshot(state: state)
        guard let directory = try? directory() else { return snapshot }
        if let data = try? Data(contentsOf: directory.appendingPathComponent("quick-connect.json")) {
            let running = state == .connected || state == .disconnecting
                ? (try? JSONDecoder().decode(Running.self, from: data))?.running : nil
            let choice = running ?? (try? JSONDecoder().decode(Choice.self, from: data))
            (snapshot.node, snapshot.exit, snapshot.routing) = (choice?.node, choice?.exit, choice?.proxyMode)
        }
        snapshot.traffic = VpnTrafficTotal.read(in: directory)
        return snapshot
    }

    /// A start can still be connecting. A stop must be confirmed by the system.
    static func set(connected: Bool) async -> String? {
        do {
            guard let manager = try await manager() else { return "no VPN profile" }
            return try await set(connected, manager)
        } catch {
            // Only our own texts are known to name no node or address.
            let error = error as NSError
            return error.domain == "PolarisVPN" ? error.localizedDescription : "\(error.domain) (\(error.code))"
        }
    }

    private static func set(_ connected: Bool, _ manager: NETunnelProviderManager) async throws -> String? {
        let initialConnection = manager.connection
        let initialStatus = initialConnection.status
        guard connected else {
            if isDisconnected(initialStatus) { return nil }
            if initialStatus != .disconnecting { initialConnection.stopVPNTunnel() }
            let settled = await settle(initialConnection, seconds: 15, until: isDisconnected)
            return isDisconnected(settled) ? nil : "the system has not confirmed the tunnel stopped"
        }
        if !isDisconnected(initialStatus) { return startDisposition(initialStatus) }
        try checkStart(manager)
        if !manager.isEnabled {
            // Another VPN app was selected since the last connection.
            manager.isEnabled = true
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        }
        let connection = manager.connection
        let current = connection.status
        if !isDisconnected(current) { return startDisposition(current) }
        try connection.startVPNTunnel()
        var left = false
        let status = await settle(connection, seconds: 15) { status in
            let idle = isDisconnected(status)
            defer { left = left || !idle }
            return status == .connected || status == .reasserting || (left && idle)
        }
        if isDisconnected(status) {
            try await connection.fetchLastDisconnectError()
            return "the tunnel stopped before connecting"
        }
        return startDisposition(status)
    }

    private static func isDisconnected(_ status: NEVPNStatus) -> Bool {
        status == .disconnected || status == .invalid
    }

    private static func startDisposition(_ status: NEVPNStatus) -> String? {
        switch status {
        case .connected, .connecting, .reasserting: return nil
        default: return "the system has not confirmed the tunnel started"
        }
    }

    private static func manager() async throws -> NETunnelProviderManager? {
        guard let id = Bundle.main.bundleIdentifier, let end = id.lastIndex(of: ".") else { return nil }
        let matches = try await NETunnelProviderManager.loadAllFromPreferences().filter {
            ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == id[..<end] + ".PacketTunnel"
        }
        return matches.count == 1 ? matches[0] : nil
    }

    private static func checkStart(_ manager: NETunnelProviderManager) throws {
        let profile = (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration
        _ = try vpnQuickStart(in: directory(), profile: profile)
    }

    private static func directory() throws -> URL {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String,
              let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
        else { throw CocoaError(.fileNoSuchFile) }
        return try vpnAppGroupStorageDirectory(in: container, create: false)
    }

    private static func settle(_ connection: NEVPNConnection, seconds: Double,
                               until settled: (NEVPNStatus) -> Bool) async -> NEVPNStatus {
        let deadline = Date(timeIntervalSinceNow: seconds)
        while !settled(connection.status), Date() < deadline {
            do { try await Task.sleep(for: .milliseconds(200)) }
            catch { break }
        }
        return connection.status
    }

    private static func traffic(_ connection: NEVPNConnection) async -> VpnTrafficTotal? {
        guard let session = connection as? NETunnelProviderSession else { return nil }
        let reply: Data? = await withCheckedContinuation { continuation in
            do { try session.sendProviderMessage(Data("traffic".utf8)) { continuation.resume(returning: $0) } }
            catch { continuation.resume(returning: nil) }
        }
        return reply.flatMap { try? JSONDecoder().decode(VpnTrafficTotal.self, from: $0) }
    }
}

struct QuickToggleIntent: SetValueIntent {
    static let title: LocalizedStringResource = "quick_widget_small"
    static let isDiscoverable = false

    @Parameter(title: "quick_connected") var value: Bool

    init() {}
    init(connect: Bool) { value = connect }

    func perform() async throws -> some IntentResult {
        // The App can show the state when the system has not confirmed the request.
        if let reason = await QuickConnection.set(connected: value) {
            return .result(opensIntent: OpenPolarisIntent(connect: value, reason: reason))
        }
        return .result()
    }
}

/// `QuickRoutingIntent` runs in the App, whose own version reaches the Rust runtime.
func setRouting(_: String) async -> Bool { false }
