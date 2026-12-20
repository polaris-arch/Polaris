import Foundation

/// A missing or unsatisfied native path has unknown cost. Only an explicit,
/// settled unsatisfied path establishes that the App has no available path.
final class MeasurementDeviceState {
    private let lock = NSLock()
    private var metered: Bool?
    private var unsatisfiedSince: TimeInterval?

    func recordPath(metered: Bool?, unsatisfied: Bool, now: TimeInterval = ProcessInfo.processInfo.systemUptime) {
        lock.lock(); defer { lock.unlock() }
        self.metered = metered
        unsatisfiedSince = unsatisfied ? (unsatisfiedSince ?? now) : nil
    }

    func snapshot(powerSave: Bool, appActive: Bool = false,
                  now: TimeInterval = ProcessInfo.processInfo.systemUptime) -> [String: Any] {
        lock.lock(); defer { lock.unlock() }
        var result: [String: Any] = ["powerSave": powerSave, "appActive": appActive]
        if let metered { result["metered"] = metered }
        else { result["metered"] = NSNull() }
        // Match the desktop network watcher's 1.5s settle window. No separate timer.
        if let unsatisfiedSince, now - unsatisfiedSince >= 1.5 { result["networkOffline"] = true }
        return result
    }
}
