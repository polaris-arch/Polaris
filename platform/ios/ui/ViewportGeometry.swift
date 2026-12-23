import Foundation
#if canImport(UIKit)
import UIKit


/// Renderer-neutral facts of the same attached content view. Native consumers
/// may require a scene; the legacy Web payload also permits an absent scene.
@MainActor
struct AttachedViewportInputs {
    let window: UIWindow
    let scene: UIWindowScene?
    let bounds: CGRect
    let safeInsets: UIEdgeInsets

    static func capture(in view: UIView, expecting window: UIWindow) -> Self? {
        guard view.window === window else { return nil }
        let scene = window.windowScene
        let bounds = view.bounds
        let safeInsets = view.safeAreaInsets
        guard view.window === window, window.windowScene === scene else { return nil }
        return Self(window: window, scene: scene, bounds: bounds, safeInsets: safeInsets)
    }
}
#endif

/// An active UIKit region in the source view's own coordinates, including the
/// system's interaction margins. Consumers choose their own coordinate policy.
struct ActiveReservedViewportRegion: Equatable {
    enum Kind: String { case division, occlusion }

    let kind: Kind
    let frame: CGRect

    #if canImport(UIKit)
    @MainActor static func capture(in view: UIView) -> [Self] {
        guard #available(iOS 27.1, *) else { return [] }
        return [Kind.division, .occlusion].flatMap { kind in
            readUIKitRegions(in: view, kind: kind).compactMap { region in
                guard region.isActive else { return nil }
                return Self(kind: kind, frame: region.frame)
            }
        }
    }

    /// Read exactly one kind in the supplied view's own coordinates. The
    /// consumer still decides which active frames it uses and when it reads
    /// them; a sheet's fold-only layout need not observe any occlusion region.
    @available(iOS 27.1, *)
    @MainActor static func readUIKitRegions(in view: UIView, kind: Kind) -> [UIView.ReservedRegion] {
        let nativeKind: UIView.ReservedRegion.Kind = switch kind {
        case .division: .division
        case .occlusion: .occlusion
        }
        return view.reservedRegions(kind: nativeKind)
    }
    #endif
}

struct ReservedViewportRegion: Encodable, Equatable {
    let kind: String
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init?(_ region: ActiveReservedViewportRegion, in bounds: CGRect) {
        // A zero-thickness division line is still an active partition.
        guard let rect = ViewportRect(region.frame, in: bounds, retainingEmpty: true) else { return nil }
        kind = region.kind.rawValue
        x = rect.x
        y = rect.y
        width = rect.width
        height = rect.height
    }
}

struct ViewportRect: Encodable, Equatable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double

    init?(_ frame: CGRect, in bounds: CGRect) {
        self.init(frame, in: bounds, retainingEmpty: false)
    }

    fileprivate init?(_ frame: CGRect, in bounds: CGRect, retainingEmpty: Bool) {
        let rect = frame.intersection(bounds)
        guard (retainingEmpty ? !rect.isNull : !rect.isEmpty), !rect.isInfinite,
              rect.minX.isFinite, rect.minY.isFinite,
              rect.width.isFinite, rect.height.isFinite else { return nil }
        x = rect.minX - bounds.minX
        y = rect.minY - bounds.minY
        width = rect.width
        height = rect.height
    }
}

struct VerticalBarViewportLayout: Encodable, Equatable {
    let frame: ViewportRect
    let statusBar: ViewportRect?
}

struct ViewportSnapshot: Encodable, Equatable {
    let x: Double
    let y: Double
    let width: Double
    let height: Double
    let windowAspectRatio: Double?
    let top: Double
    let right: Double
    let bottom: Double
    let left: Double
    let horizontalSizeClass: String
    let verticalSizeClass: String
    let isPad: Bool
    let fontScale: Double
    let keyboardVisibleBottom: Double
    let verticalBarEdge: String
    let verticalBarSide: String
    let portraitBottomSide: String?
    let verticalBarLayout: VerticalBarViewportLayout?
    let reservedRegions: [ReservedViewportRegion]
}

/// One physical submission slot for this view. A changed attachment or
/// document invalidates its receipt, but cannot cancel the in-flight call.
struct ViewportDelivery {
    struct Scope: Equatable {
        let lifetime: UInt64
        let document: UInt64
    }

    enum Completion: Equatable { case ignored, stale, current }

    private var inFlight: (sequence: UInt64, scope: Scope)?
    private(set) var delivered: ViewportSnapshot?

    var isInFlight: Bool { inFlight != nil }

    mutating func begin(sequence: UInt64, scope: Scope) {
        precondition(!isInFlight)
        inFlight = (sequence, scope)
    }

    mutating func invalidateBaseline() { delivered = nil }

    mutating func finish(sequence: UInt64, in scope: Scope,
                         written snapshot: ViewportSnapshot?) -> Completion {
        guard let submission = inFlight, submission.sequence == sequence else { return .ignored }
        inFlight = nil
        guard submission.scope == scope else { return .stale }
        if let snapshot { delivered = snapshot }
        return .current
    }
}

// All inputs are already in the observer's UIKit coordinate space. The
// caller still owns window membership, trait tracking and document delivery.
enum ViewportGeometry {
    static func sideNavigationSafeTop(windowTop: CGFloat, verticalCorner: CGFloat,
                                      oppositeCorner: CGFloat, viewTopInWindow: CGFloat) -> CGFloat {
        let corner = min(verticalCorner, oppositeCorner)
        return max(0, max(windowTop, corner) - viewTopInWindow)
    }

    static func keyboardVisibleBottom(in bounds: CGRect, keyboardFrame: CGRect) -> CGFloat {
        let keyboardIntersection = bounds.intersection(keyboardFrame)
        return keyboardIntersection.isNull || keyboardIntersection.isEmpty
            ? bounds.height
            : max(0, min(bounds.height, keyboardIntersection.minY - bounds.minY))
    }
}
