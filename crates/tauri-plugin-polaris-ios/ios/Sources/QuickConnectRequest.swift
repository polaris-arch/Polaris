import Foundation

/// The app-side, process-local handoff. Does not wake the renderer or connect.
/// Only the admitted app renderer asks for this receipt; a nudge never drains it.
@MainActor
enum QuickConnectRequest {
    struct Receipt {
        let refusalReason: String?
    }

    // OpenPolarisIntent also belongs to the extension and cannot import this module.
    private static let domain = "PolarisQuickConnect"
    static let notification = Notification.Name(domain)

    static func take() -> Receipt? {
        let defaults = UserDefaults.standard
        guard defaults.volatileDomainNames.contains(domain) else { return nil }
        let reason = defaults.volatileDomain(forName: domain)["reason"] as? String
        defaults.removeVolatileDomain(forName: domain)
        return Receipt(refusalReason: reason)
    }
}
