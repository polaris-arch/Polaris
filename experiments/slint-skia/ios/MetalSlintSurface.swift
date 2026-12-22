import UIKit

@MainActor final class MetalSlintSurface: HostedSlintSurface {
    @MainActor private final class InputView: UIView {
        weak var owner: MetalSlintSurface?
        private var primary: UITouch?
        func cancelPrimary() { primary = nil }
        override func didMoveToWindow() {
            super.didMoveToWindow()
            owner?.attachmentChanged()
        }
        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard primary == nil, let first = touches.first else { return }
            if owner?.touch(0, first.location(in: self)) == true { primary = first }
        }
        override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard let primary, touches.contains(primary) else { return }
            _ = owner?.touch(1, primary.location(in: self))
        }
        override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard let first = primary, touches.contains(first) else { return }
            primary = nil
            _ = owner?.touch(2, first.location(in: self))
        }
        override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard let first = primary, touches.contains(first) else { return }
            primary = nil
            _ = owner?.touch(3, first.location(in: self))
        }
    }

    @MainActor private final class FrameTarget: NSObject {
        weak var owner: MetalSlintSurface?
        @objc func tick(_ link: CADisplayLink) {
            if let owner { owner.draw(link) } else { link.invalidate() }
        }
    }

    private let view = InputView()
    private let frameTarget = FrameTarget()
    private let actionLabel: String
    private var handle: UInt = 0
    private var link: CADisplayLink?
    private var geometry: HostedGeometry?
    private var active = false
    private var generation: UInt64 = 0
    private var mountedEpoch: UInt64?
    private var submitted = false
    private var consecutiveMisses = 0
    private static let retryBudget = 4

    // Values match PolarisDuoBridge.h and viewport.rs.
    enum FrameOutcome: UInt8 {
        case unavailable = 0, submitted, occluded, timeout, skipped, error
    }
    private(set) var lastFrameOutcome: FrameOutcome = .unavailable
    var contentView: UIView { view }
    var onDetails: ((HostedGeometry) -> Void)?

    init(actionLabel: String) {
        self.actionLabel = actionLabel
        view.owner = self
        frameTarget.owner = self
        view.isMultipleTouchEnabled = false
    }

    deinit {
        let ownedHandle = handle
        if ownedHandle != 0 {
            if Thread.isMainThread { polaris_duo_destroy(ownedHandle) }
            else { DispatchQueue.main.async { polaris_duo_destroy(ownedHandle) } }
        }
    }

    func updateGeometry(_ geometry: HostedGeometry?) {
        guard self.geometry != geometry else { return }
        retire()
        self.geometry = geometry
        lastFrameOutcome = .unavailable
        if active { reconcile() }
    }

    func setActive(_ active: Bool) {
        guard self.active != active else { return }
        self.active = active
        if active { reconcile() } else { retire(); lastFrameOutcome = .unavailable }
    }

    private func retire() {
        link?.invalidate()
        link = nil
        view.cancelPrimary()
        submitted = false
        consecutiveMisses = 0
        if let epoch = mountedEpoch {
            mountedEpoch = nil
            if !polaris_duo_deactivate(handle, epoch) {
                let discarded = handle
                handle = 0
                polaris_duo_destroy(discarded)
            }
        }
    }

    private func attachmentChanged() {
        updateGeometry(nil)
        view.superview?.setNeedsLayout()
    }

    private func matchesLiveView(_ geometry: HostedGeometry) -> Bool {
        guard let window = view.window,
              let scene = window.windowScene, scene.activationState == .foregroundActive else { return false }
        return ObjectIdentifier(window) == geometry.window && ObjectIdentifier(scene) == geometry.scene
            && view.bounds == geometry.bounds && view.safeAreaInsets == geometry.safeInsets
            && scene.screen.scale == geometry.scale && geometry.bounds.width > 0 && geometry.bounds.height > 0
    }

    private func reconcile() {
        guard active, let geometry, matchesLiveView(geometry), mountedEpoch == nil else { return }
        if handle == 0 {
            let bytes = Array(actionLabel.utf8)
            guard !bytes.isEmpty, bytes.count <= 1024 else { return }
            let address = UInt(bitPattern: Unmanaged.passRetained(view).toOpaque())
            let context = UInt(bitPattern: Unmanaged.passUnretained(self).toOpaque())
            handle = bytes.withUnsafeBufferPointer { label in
                polaris_duo_create(address, label.baseAddress, label.count, context, { address in
                    guard let pointer = UnsafeRawPointer(bitPattern: address) else { return }
                    // Rust accesses the UIKit handle exclusively on main. A
                    // future renderer callback may release from elsewhere.
                    if Thread.isMainThread { Unmanaged<UIView>.fromOpaque(pointer).release() }
                    else { DispatchQueue.main.async {
                        if let pointer = UnsafeRawPointer(bitPattern: address) {
                            Unmanaged<UIView>.fromOpaque(pointer).release()
                        }
                    } }
                }, { reference in
                    guard Thread.isMainThread,
                          let pointer = UnsafeRawPointer(bitPattern: reference) else { return }
                    MainActor.assumeIsolated {
                        let host = Unmanaged<MetalSlintSurface>.fromOpaque(pointer).takeUnretainedValue()
                        host.queueDetails()
                    }
                })
            }
        }
        guard handle != 0 else { return }
        guard generation != .max else { lastFrameOutcome = .error; return }
        generation += 1
        let epoch = generation
        let safe = geometry.safeInsets
        guard polaris_duo_geometry(handle, epoch, Float(geometry.bounds.width), Float(geometry.bounds.height),
                                   Float(geometry.scale), Float(safe.top), Float(safe.right),
                                   Float(safe.bottom), Float(safe.left)) else {
            let discarded = handle
            handle = 0
            polaris_duo_destroy(discarded)
            lastFrameOutcome = .error
            NSLog("PolarisSlintDuoProbe: viewport mount failed (epoch %llu)", epoch)
            return
        }
        mountedEpoch = epoch
        lastFrameOutcome = .unavailable
        let display = CADisplayLink(target: frameTarget, selector: #selector(FrameTarget.tick(_:)))
        display.preferredFramesPerSecond = 30
        display.add(to: .main, forMode: .common)
        link = display
    }

    private func draw(_ sender: CADisplayLink) {
        guard sender === link, active, let epoch = mountedEpoch else { return }
        guard let geometry, matchesLiveView(geometry) else {
            attachmentChanged()
            return
        }
        let result = FrameOutcome(rawValue: polaris_duo_frame(handle, epoch)) ?? .error
        lastFrameOutcome = result
        switch result {
        case .submitted:
            submitted = true
            consecutiveMisses = 0
        case .occluded, .timeout, .skipped:
            consecutiveMisses += 1
            if consecutiveMisses >= Self.retryBudget {
                retire()
                NSLog("PolarisSlintDuoProbe: bounded frame retry exhausted (epoch %llu, outcome %u)",
                      epoch, UInt32(result.rawValue))
            }
        case .unavailable, .error:
            retire()
            NSLog("PolarisSlintDuoProbe: frame not submitted (epoch %llu, outcome %u)",
                  epoch, UInt32(result.rawValue))
        }
    }

    /// Input can run before the next tracked layout, even with unchanged
    /// bounds and insets. Recheck on input/effect, not on every display tick.
    private func currentInputGeometry() -> HostedGeometry? {
        guard let geometry, matchesLiveView(geometry),
              Self.sameReservedRegions(ActiveReservedViewportRegion.capture(in: view),
                                       geometry.reserved) else {
            attachmentChanged()
            return nil
        }
        return geometry
    }

    private static func sameReservedRegions(_ current: [ActiveReservedViewportRegion],
                                            _ mounted: [ActiveReservedViewportRegion]) -> Bool {
        if current == mounted { return true }
        guard current.count == mounted.count else { return false }
        // The API need not enumerate equal regions in the same order.
        var unmatched = mounted
        for region in current {
            guard let index = unmatched.firstIndex(of: region) else { return false }
            unmatched.remove(at: index)
        }
        return true
    }

    private func touch(_ phase: UInt8, _ point: CGPoint) -> Bool {
        guard active, submitted, let epoch = mountedEpoch, currentInputGeometry() != nil else { return false }
        return polaris_duo_touch(handle, epoch, phase, Float(point.x), Float(point.y))
    }

    private func queueDetails() {
        guard let epoch = mountedEpoch else { return }
        Task { @MainActor [weak self] in
            guard let self, self.active, self.submitted, self.mountedEpoch == epoch,
                  let geometry = self.currentInputGeometry() else { return }
            self.onDetails?(geometry)
        }
    }
}
