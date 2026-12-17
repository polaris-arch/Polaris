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
    /// Download and upload of this connection, or of the last one once it has ended.
    var traffic: [UInt64]?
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
        switch status {
        case .connected, .reasserting: state = .connected
        case .connecting: state = .connecting
        case .disconnecting: state = .disconnecting
        default: state = mayStart(manager) ? .disconnected : .needsApp
        }
        var snapshot = snapshot(state)
        if state == .connected {
            snapshot.connectedAt = manager.connection.connectedDate
            snapshot.traffic = await traffic(manager.connection)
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
        if state == .disconnected || state == .needsApp { snapshot.traffic = vpnLastTraffic(in: directory) }
        return snapshot
    }

    /// False when only the App can do it.
    static func set(connected: Bool) async throws -> Bool {
        guard let manager = try await manager() else { return false }
        let connection = manager.connection
        guard connected else {
            connection.stopVPNTunnel()
            _ = await settle(connection, seconds: 15) { $0 == .disconnected || $0 == .invalid }
            return true
        }
        guard connection.status == .disconnected || connection.status == .invalid else { return true }
        guard mayStart(manager) else { return false }
        if !manager.isEnabled {
            // Another VPN app was selected since the last connection.
            manager.isEnabled = true
            try await manager.saveToPreferences()
            try await manager.loadFromPreferences()
        }
        try connection.startVPNTunnel()
        var left = false
        let status = await settle(connection, seconds: 15) { status in
            let idle = status == .disconnected || status == .invalid
            defer { left = left || !idle }
            return status == .connected || (left && idle)
        }
        return status == .connected || status == .connecting
    }

    private static func manager() async throws -> NETunnelProviderManager? {
        guard let id = Bundle.main.bundleIdentifier, let end = id.lastIndex(of: ".") else { return nil }
        let matches = try await NETunnelProviderManager.loadAllFromPreferences().filter {
            ($0.protocolConfiguration as? NETunnelProviderProtocol)?.providerBundleIdentifier == id[..<end] + ".PacketTunnel"
        }
        return matches.count == 1 ? matches[0] : nil
    }

    private static func mayStart(_ manager: NETunnelProviderManager) -> Bool {
        let profile = (manager.protocolConfiguration as? NETunnelProviderProtocol)?.providerConfiguration
        return (try? vpnQuickStart(in: directory(), profile: profile)) != nil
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
        while !settled(connection.status), Date() < deadline { try? await Task.sleep(for: .milliseconds(200)) }
        return connection.status
    }

    private static func traffic(_ connection: NEVPNConnection) async -> [UInt64]? {
        guard let session = connection as? NETunnelProviderSession else { return nil }
        let reply: Data? = await withCheckedContinuation { continuation in
            do { try session.sendProviderMessage(Data("traffic".utf8)) { continuation.resume(returning: $0) } }
            catch { continuation.resume(returning: nil) }
        }
        guard let totals = reply.flatMap({ try? JSONDecoder().decode([UInt64].self, from: $0) }),
              totals.count == 2, totals != [0, 0] else { return nil }
        return totals
    }
}

struct QuickToggleIntent: SetValueIntent {
    static let title: LocalizedStringResource = "quick_widget_small"
    static let isDiscoverable = false

    @Parameter(title: "quick_connected") var value: Bool

    init() {}
    init(connect: Bool) { value = connect }

    func perform() async throws -> some IntentResult {
        let done = try await QuickConnection.set(connected: value)
        // Earlier systems only redraw the control, which then asks for the App.
        if !done, #available(iOS 18.2, *) { return .result(opensIntent: OpenPolarisIntent(connect: value)) }
        return .result()
    }
}

/// `QuickRoutingIntent` runs in the App, whose own version reaches the Rust runtime.
func setRouting(_: String) async -> Bool { false }
