import Foundation
import UIKit

@MainActor
enum ScreenOrientation {
    private static let key = "followScreenOrientation"
    private static let lockedAxes = NSMapTable<UIWindowScene, NSNumber>.weakToStrongObjects()
    private static weak var nativeRoot: UIViewController?

    static var followsSystem: Bool { UserDefaults.standard.object(forKey: key) as? Bool ?? true }

    static func registerNativeRoot(_ root: UIViewController?) {
        nativeRoot = root
        guard let root else { return }
        update(root)
    }

    static var nativeMask: UIInterfaceOrientationMask {
        legacyMask(for: nativeRoot?.viewIfLoaded?.window)
    }

    private static func update(_ root: UIViewController) {
        if #available(iOS 26.0, *) {
            root.setNeedsUpdateOfPrefersInterfaceOrientationLocked()
        } else {
            root.setNeedsUpdateOfSupportedInterfaceOrientations()
        }
    }

    private static func legacyAxis(in window: UIWindow, capture: Bool) -> UIInterfaceOrientationMask? {
        guard window.traitCollection.userInterfaceIdiom == .phone,
              let scene = window.windowScene, scene.session.role == .windowApplication else { return nil }
        if let existing = lockedAxes.object(forKey: scene) {
            return UIInterfaceOrientationMask(rawValue: existing.uintValue)
        }
        guard capture else { return nil }
        let orientation = scene.effectiveGeometry.interfaceOrientation
        guard orientation.isLandscape || orientation.isPortrait else { return nil }
        let axis: UIInterfaceOrientationMask = orientation.isLandscape ? .landscape : .portrait
        lockedAxes.setObject(NSNumber(value: axis.rawValue), forKey: scene)
        return axis
    }

    private static func legacyMask(for window: UIWindow?) -> UIInterfaceOrientationMask {
        let idiom = window?.traitCollection.userInterfaceIdiom ?? UIDevice.current.userInterfaceIdiom
        let supported: UIInterfaceOrientationMask = idiom == .pad ? .all : .allButUpsideDown
        guard !followsSystem, let window, let root = nativeRoot, root === window.rootViewController,
              let locked = legacyAxis(in: window, capture: window.isKeyWindow) else { return supported }
        // A full-screen native presenter can require another axis. UIKit must
        // still have a common orientation for its window and controller.
        var presented = root.presentedViewController
        while let next = presented?.presentedViewController { presented = next }
        if let presented, presented.supportedInterfaceOrientations.intersection(locked).isEmpty { return supported }
        return locked
    }

    static func setFollowingSystem(_ value: Bool) {
        guard value != followsSystem else { return }
        if #unavailable(iOS 26.0) {
            lockedAxes.removeAllObjects()
            if !value, let window = nativeRoot?.viewIfLoaded?.window {
                _ = legacyAxis(in: window, capture: true)
            }
        }
        UserDefaults.standard.set(value, forKey: key)
        if let nativeRoot { update(nativeRoot) }
    }
}

@_cdecl("polaris_ios_native_orientation_root")
func polarisIOSNativeOrientationRoot(_ rawRoot: UInt) {
    MainActor.assumeIsolated {
        let root = UnsafeRawPointer(bitPattern: rawRoot).map {
            Unmanaged<UIViewController>.fromOpaque($0).takeUnretainedValue()
        }
        ScreenOrientation.registerNativeRoot(root)
    }
}

@_cdecl("polaris_ios_native_orientation_locked")
func polarisIOSNativeOrientationLocked() -> Bool {
    MainActor.assumeIsolated { !ScreenOrientation.followsSystem }
}

@_cdecl("polaris_ios_native_orientation_mask")
func polarisIOSNativeOrientationMask() -> UInt {
    MainActor.assumeIsolated { ScreenOrientation.nativeMask.rawValue }
}

@_cdecl("polaris_ios_orientation_preference")
func polarisIOSOrientationPreference(_ value: Int8, _ context: UInt,
                                     _ reply: @escaping @convention(c) (UInt, Bool) -> Void) {
    DispatchQueue.main.async {
        if value >= 0 {
            ScreenOrientation.setFollowingSystem(value != 0)
        }
        reply(context, ScreenOrientation.followsSystem)
    }
}
