import Foundation

/// Resolves the current App bundle's configured group through the system.
/// This does not create a directory, select a fallback, or admit a runtime.
enum AppGroupContainer {
    static func resolve() -> URL? {
        guard let group = Bundle.main.object(forInfoDictionaryKey: "PolarisAppGroup") as? String else { return nil }
        return FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: group)
    }
}
