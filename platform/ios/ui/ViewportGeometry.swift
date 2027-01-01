#if canImport(CoreGraphics)
import CoreGraphics
#else
import Foundation
#endif
#if canImport(UIKit)
import UIKit

/// Sample geometry only while the host view stays on the same window and scene.
@MainActor
struct AttachedViewportInputs {
    let scene: UIWindowScene?
    let bounds: CGRect

    static func capture(in view: UIView, expecting window: UIWindow) -> Self? {
        guard view.window === window else { return nil }
        let scene = window.windowScene
        let bounds = view.bounds
        guard view.window === window, window.windowScene === scene else { return nil }
        return Self(scene: scene, bounds: bounds)
    }
}
#endif

/// An active UIKit region in the source view's own coordinates, including the
/// system's interaction margins. Consumers choose their own coordinate policy.
struct ActiveReservedViewportRegion: Equatable {
    enum Kind { case division, occlusion }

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

enum ViewportGeometry {
    /// nil lets UIKit place its own navigation; zero is the app's bottom dock.
    static func appNavigationRail(in bounds: CGRect, tablet: Bool, compactPhone: Bool,
                                  phoneRailSide: Int8) -> Int8? {
        if tablet { return bounds.width > bounds.height ? 1 : 0 }
        return compactPhone || phoneRailSide != 0 ? phoneRailSide : nil
    }

    static func upperTabletopPane(in frame: CGRect, above fold: CGRect,
                                  avoiding regions: [ActiveReservedViewportRegion],
                                  leftToRight: Bool) -> CGRect? {
        let height = min(frame.maxY, fold.minY) - frame.minY
        guard height > 0 else { return nil }
        let upper = CGRect(x: frame.minX, y: frame.minY, width: frame.width, height: height)
        return contentPanes(in: upper, avoiding: regions, leftToRight: leftToRight).reading
    }

    static func contentPanes(in frame: CGRect, avoiding regions: [ActiveReservedViewportRegion],
                             leftToRight: Bool) -> (panes: [CGRect], reading: CGRect?, verticalDivision: Bool) {
        var panes = [frame]
        var verticalDivision = false
        for region in regions {
            panes = panes.flatMap { pane -> [CGRect] in
                let obstruction = region.frame.intersection(pane)
                guard !obstruction.isNull else { return [pane] }
                let left = CGRect(x: pane.minX, y: pane.minY,
                                  width: obstruction.minX - pane.minX, height: pane.height)
                let right = CGRect(x: obstruction.maxX, y: pane.minY,
                                   width: pane.maxX - obstruction.maxX, height: pane.height)
                let above = CGRect(x: pane.minX, y: pane.minY,
                                   width: pane.width, height: obstruction.minY - pane.minY)
                let below = CGRect(x: pane.minX, y: obstruction.maxY,
                                   width: pane.width, height: pane.maxY - obstruction.maxY)
                if region.kind == .division, obstruction.height >= pane.height {
                    verticalDivision = true
                    return [left, right].filter { !$0.isEmpty }
                }
                return [left, right, above, below].filter { !$0.isEmpty }
                    .max(by: { $0.width * $0.height < $1.width * $1.height }).map { [$0] } ?? []
            }
        }
        panes.sort { leftToRight ? $0.minX < $1.minX : $0.maxX > $1.maxX }
        let reading = panes.enumerated().max(by: { lhs, rhs in
            let left = lhs.element.width * lhs.element.height
            let right = rhs.element.width * rhs.element.height
            return left == right ? lhs.offset > rhs.offset : left < right
        })?.element
        return (panes, reading, verticalDivision)
    }

    static func keyboardVisibleBottom(in bounds: CGRect, keyboardFrame: CGRect) -> CGFloat {
        let keyboardIntersection = bounds.intersection(keyboardFrame)
        return keyboardIntersection.isNull || keyboardIntersection.isEmpty
            ? bounds.height
            : max(0, min(bounds.height, keyboardIntersection.minY - bounds.minY))
    }
}
