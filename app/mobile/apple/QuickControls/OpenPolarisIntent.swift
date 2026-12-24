import AppIntents

/// Compiled into the App as well: the system runs an intent that opens the App there.
struct OpenPolarisIntent: AppIntent {
    static let title: LocalizedStringResource = "quick_needs_app"
    static let isDiscoverable = false
    @available(iOS 26.0, *)
    static var supportedModes: IntentModes { .foreground(.immediate) }
    // The scene reads the volatile request in the app process.
    @available(iOS 27.0, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }

    @Parameter(title: "quick_connect", default: false) var connect: Bool
    /// Why the widget could not do it by itself, for the App's log.
    @Parameter(title: "quick_needs_app", default: "") var reason: String

    init() {}
    init(connect: Bool, reason: String) { self.connect = connect; self.reason = reason }

    /// The UIKit scene takes the request from the App's volatile domain. A
    /// later process launch cannot repeat it.
    @MainActor func perform() async throws -> some IntentResult {
        if connect {
            UserDefaults.standard.removeVolatileDomain(forName: "PolarisQuickConnect")
            UserDefaults.standard.setVolatileDomain(["reason": reason], forName: "PolarisQuickConnect")
            NotificationCenter.default.post(name: .init("PolarisQuickConnect"), object: nil)
        }
        return .result()
    }
}

// iOS 18 invokes the app through the original App Intent property.
@available(*, deprecated)
extension OpenPolarisIntent {
    static var openAppWhenRun: Bool { true }
}
