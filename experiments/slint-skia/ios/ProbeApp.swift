import UIKit

// An explicit probe-only launch override. The command-line fixture reads the
// existing app copy; no product locale, preference or bundled asset changes.
enum ProbeConnectionLabel {
    private static let flag = "--probe-connections-label"
    private static let defaultLabel = "Open native details"

    static func resolve(for tabID: String, arguments: [String]) -> String {
        guard tabID == "connections",
              let index = arguments.indices.dropFirst().first(where: { arguments[$0] == flag }),
              arguments.indices.contains(index + 1),
              !arguments.dropFirst(index + 1).contains(flag) else {
            return defaultLabel
        }
        let label = arguments[index + 1]
        // Keep malformed test inputs from parking the pane. The Rust ABI
        // independently enforces the same length bound and checks UTF-8.
        guard !label.isEmpty, !label.hasPrefix("--"), label.utf8.count <= 1024 else {
            return defaultLabel
        }
        return label
    }
}

@main final class ProbeAppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication,
                     configurationForConnecting session: UISceneSession,
                     options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = ProbeSceneDelegate.self
        return configuration
    }
}

@MainActor final class ProbeSceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession,
               options connectionOptions: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        let tabs = [
            PrototypeTab(id: "overview", title: "Home", symbol: "chart.line.uptrend.xyaxis"),
            PrototypeTab(id: "connections", title: "Connections", symbol: "point.3.connected.trianglepath"),
        ]
        window.rootViewController = makeDuoShell(tabs: tabs, detailTitle: "Native UIKit sheet") { tabID in
            MetalSlintSurface(actionLabel: ProbeConnectionLabel.resolve(
                for: tabID, arguments: ProcessInfo.processInfo.arguments))
        }
        self.window = window
        window.makeKeyAndVisible()
    }
}
