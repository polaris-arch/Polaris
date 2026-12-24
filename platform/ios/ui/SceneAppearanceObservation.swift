import Foundation
import UIKit

/// A window scene reports the system appearance even if its content view
/// overrides the interface style. No renderer or window ownership lives here.
@MainActor
final class SceneAppearanceObservation {
    private weak var scene: UIWindowScene?
    private var registration: (any UITraitChangeRegistration)?
    private var binding: UUID?

    func observe(_ scene: UIWindowScene?, receive: @escaping @MainActor (UIUserInterfaceStyle) -> Void) {
        guard let scene else { stop(); return }
        guard self.scene !== scene else { return }
        stop()
        self.scene = scene
        let binding = UUID()
        self.binding = binding
        registration = scene.registerForTraitChanges([UITraitUserInterfaceStyle.self]) {
            [weak self] (source: UIWindowScene, _: UITraitCollection) in
            guard let self, self.scene === source, self.binding == binding else { return }
            receive(source.traitCollection.userInterfaceStyle)
        }
    }

    func stop() {
        binding = nil
        if let registration { scene?.unregisterForTraitChanges(registration) }
        registration = nil
        scene = nil
    }
}
