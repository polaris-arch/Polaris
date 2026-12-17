import AppIntents

/// Compiled into the App as well: the system runs an intent that opens the App there.
struct OpenPolarisIntent: AppIntent {
    static let title: LocalizedStringResource = "quick_needs_app"
    static let isDiscoverable = false
    static let openAppWhenRun = true

    @Parameter(title: "quick_connect", default: false) var connect: Bool

    init() {}
    init(connect: Bool) { self.connect = connect }

    /// `QuickConnectBridge.swift` takes the request over. It lives in memory only, so a
    /// later start of the App can never repeat it.
    @MainActor func perform() async throws -> some IntentResult {
        if connect {
            UserDefaults.standard.removeVolatileDomain(forName: "PolarisQuickConnect")
            UserDefaults.standard.setVolatileDomain(["connect": true], forName: "PolarisQuickConnect")
            NotificationCenter.default.post(name: .init("PolarisQuickConnect"), object: nil)
        }
        return .result()
    }
}
