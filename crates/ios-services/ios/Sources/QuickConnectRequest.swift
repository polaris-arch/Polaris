import Foundation

/// The app's process-local handoff. One active scene can claim the current
/// connect intent until Rust answers, including across a scene replacement.
@MainActor
enum QuickConnectRequest {
    struct Receipt {
        let refusalReason: String?
    }

    // OpenPolarisIntent also belongs to the extension and cannot import this module.
    private static let domain = "PolarisQuickConnect"
    static let notification = Notification.Name(domain)

    private static var claimed = false

    static func claim() -> Receipt? {
        let defaults = UserDefaults.standard
        guard !claimed, defaults.volatileDomainNames.contains(domain) else { return nil }
        claimed = true
        let reason = defaults.volatileDomain(forName: domain)["reason"] as? String
        return Receipt(refusalReason: reason)
    }

    static func complete(handled: Bool) {
        guard claimed else { return }
        claimed = false
        if handled {
            // Another request while this start was outstanding has the same goal.
            UserDefaults.standard.removeVolatileDomain(forName: domain)
        }
    }
}
