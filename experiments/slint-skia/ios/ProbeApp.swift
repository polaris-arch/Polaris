import UIKit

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
        window.rootViewController = makeDuoShell(tabs: tabs, detailTitle: "Native UIKit sheet") { _ in
            MetalSlintSurface(actionLabel: "Open native details")
        }
        self.window = window
        window.makeKeyAndVisible()
    }
}
