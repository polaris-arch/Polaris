import AppIntents

/// Switches smart, global or direct routing. Compiled into the App as well: only the App has
/// the Rust runtime, so the system has to run this there, launching it in the background if needed.
struct QuickRoutingIntent: AppIntent {
    static let title: LocalizedStringResource = "quick_widget_small"
    static let isDiscoverable = false
    @available(iOS 26.0, *)
    static var supportedModes: IntentModes { .foreground(.dynamic) }
    @available(iOS 27.0, *)
    static var allowedExecutionTargets: IntentExecutionTargets { .main }

    @Parameter(title: "quick_widget_small") var mode: String

    init() {}
    init(mode: String) { self.mode = mode }

    func perform() async throws -> some IntentResult {
        let done = await setRouting(mode)
        if !done { return .result(opensIntent: OpenPolarisIntent()) }
        return .result()
    }
}

/// Before `allowedExecutionTargets`, this conformance is what moves a widget's intent into the App.
@available(iOSApplicationExtension, unavailable)
@available(*, deprecated)
extension QuickRoutingIntent: ForegroundContinuableIntent {}
