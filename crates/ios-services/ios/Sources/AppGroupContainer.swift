import Foundation

/// Resolves the current App bundle's configured group through the system.
/// This does not create a directory, select a fallback, or admit a runtime.
enum AppGroupContainer {
    private static func resolve() -> URL? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String else { return nil }
        return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
    }

    struct MissingContainer: LocalizedError, CustomNSError {
        static let errorDomain = "PolarisVPN"
        var errorCode: Int { 1 }
        var errorDescription: String? {
            "App Group is unavailable. Sign the iOS App and Packet Tunnel with the same group."
        }
        var errorUserInfo: [String: Any] {
            [NSLocalizedDescriptionKey: errorDescription ?? ""]
        }
    }

    static func storageDirectory(create: Bool) throws -> URL {
        guard let container = resolve() else { throw MissingContainer() }
        return try vpnAppGroupStorageDirectory(in: container, create: create)
    }
}

private enum GroupDirectoryReceipt: UInt8 {
    case directory = 0, containerUnavailable, storageUnavailable
}

/// A synchronous readback from the existing safe directory resolver. Rust
/// copies the temporary path or diagnostic before the callback returns.
@_cdecl("polaris_ios_app_group_directory")
func polarisIosAppGroupDirectory(create: Bool, context: UnsafeMutableRawPointer,
                                 receive: @convention(c) (UnsafeMutableRawPointer, UInt8, UnsafePointer<CChar>) -> Void) {
    let receipt: (GroupDirectoryReceipt, String)
    do {
        receipt = (.directory, try AppGroupContainer.storageDirectory(create: create).path)
    } catch let error as AppGroupContainer.MissingContainer {
        receipt = (.containerUnavailable, error.localizedDescription)
    } catch {
        receipt = (.storageUnavailable, error.localizedDescription)
    }
    receipt.1.withCString { receive(context, receipt.0.rawValue, $0) }
}
