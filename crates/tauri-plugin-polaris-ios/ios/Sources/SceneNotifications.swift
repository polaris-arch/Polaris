import Foundation

/// Observation of one existing scene, not activation or window authority.
/// Callers select the scene and decide what work each notification permits.
@MainActor
final class SceneNotifications {
    private let center: NotificationCenter
    private var observers: [NSObjectProtocol] = []
    private var binding: UUID?
    private(set) weak var scene: NSObject?

    init(center: NotificationCenter = .default) {
        self.center = center
    }

    func observe(_ scene: NSObject?, names: [Notification.Name],
                 receive: @escaping @MainActor (Notification.Name) -> Void) {
        guard let scene else { stop(); return }
        guard self.scene !== scene else { return }
        stop()
        self.scene = scene
        let binding = UUID()
        self.binding = binding
        observers = names.map { name in
            center.addObserver(forName: name, object: scene, queue: .main) { [weak self] notification in
                let name = notification.name
                MainActor.assumeIsolated {
                    guard let self, self.scene != nil, self.binding == binding else { return }
                    receive(name)
                }
            }
        }
    }

    func stop() {
        binding = nil
        scene = nil
        observers.forEach { center.removeObserver($0) }
        observers.removeAll()
    }

    deinit {
        observers.forEach { center.removeObserver($0) }
    }
}
