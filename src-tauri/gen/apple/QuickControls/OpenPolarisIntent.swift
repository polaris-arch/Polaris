import AppIntents

/// Compiled into the App as well: the system runs an intent that opens the App there.
struct OpenPolarisIntent: AppIntent {
    static let title: LocalizedStringResource = "quick_needs_app"
    static let isDiscoverable = false
    static let openAppWhenRun = true

    func perform() async throws -> some IntentResult { .result() }
}
