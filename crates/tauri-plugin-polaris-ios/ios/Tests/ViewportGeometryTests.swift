import Foundation

/// Compile with platform/ios/ui/ViewportGeometry.swift; no UIKit/WK host.
@main
struct ViewportGeometryTests {
    static func main() throws {
        let bounds = CGRect(x: 40, y: 80, width: 800, height: 600)
        let nativeHinge = ActiveReservedViewportRegion(kind: .division, frame: CGRect(x: 400, y: 20, width: 0, height: 750))
        let hinge = ReservedViewportRegion(nativeHinge, in: bounds)
        precondition(nativeHinge.frame.minX == 400 && nativeHinge.frame.minY == 20 && nativeHinge.frame.height == 750)
        precondition(hinge?.kind == "division" && hinge?.x == 360 && hinge?.y == 0 && hinge?.width == 0 && hinge?.height == 600)
        let crossHinge = ReservedViewportRegion(.init(kind: .division, frame: CGRect(x: 0, y: 390, width: 900, height: 0)), in: bounds)
        precondition(crossHinge?.x == 0 && crossHinge?.y == 310 && crossHinge?.width == 800 && crossHinge?.height == 0)
        precondition(ReservedViewportRegion(.init(kind: .occlusion, frame: .null), in: bounds) == nil)
        let notch = ReservedViewportRegion(.init(kind: .occlusion, frame: CGRect(x: 25, y: 50, width: 85, height: 60)), in: bounds)
        precondition(notch?.kind == "occlusion" && notch?.x == 0 && notch?.y == 0 && notch?.width == 70 && notch?.height == 30)
        precondition(ReservedViewportRegion(.init(kind: .division, frame: CGRect(x: 0, y: 200, width: 0, height: 40)), in: bounds) == nil)
        precondition(ViewportRect(CGRect(x: 400, y: 20, width: 0, height: 750), in: bounds) == nil)
        precondition(ViewportRect(CGRect.infinite, in: .infinite) == nil)
        let rail = ViewportRect(CGRect(x: 30, y: 60, width: 90, height: 700), in: bounds)!
        precondition(rail.x == 0 && rail.y == 0 && rail.width == 80 && rail.height == 600)
        let keyboardBottom = ViewportGeometry.keyboardVisibleBottom(in: bounds,
            keyboardFrame: CGRect(x: 20, y: 480, width: 830, height: 260))
        precondition(keyboardBottom == 400)
        precondition(ViewportGeometry.keyboardVisibleBottom(in: bounds,
            keyboardFrame: CGRect(x: 20, y: 680, width: 830, height: 0)) == 600)
        precondition(ViewportGeometry.keyboardVisibleBottom(in: bounds,
            keyboardFrame: CGRect(x: 1200, y: 480, width: 300, height: 100)) == 600)
        precondition(ViewportGeometry.keyboardVisibleBottom(in: bounds, keyboardFrame: .null) == 600)
        precondition(ViewportGeometry.keyboardVisibleBottom(in: bounds,
            keyboardFrame: CGRect(x: 40, y: 20, width: 800, height: 800)) == 0)
        let safeTop = ViewportGeometry.sideNavigationSafeTop(windowTop: 44, verticalCorner: 70,
            oppositeCorner: 56, viewTopInWindow: 16)
        precondition(safeTop == 40)
        precondition(ViewportGeometry.sideNavigationSafeTop(windowTop: 44, verticalCorner: 70,
            oppositeCorner: 0, viewTopInWindow: 48) == 0)
        let snapshot = ViewportSnapshot(x: 40, y: 80, width: 800, height: 600,
            windowAspectRatio: nil, top: Double(safeTop), right: 11, bottom: 21, left: 31,
            horizontalSizeClass: "regular", verticalSizeClass: "compact", isPad: true, fontScale: 1.2,
            keyboardVisibleBottom: Double(keyboardBottom), verticalBarEdge: "leading", verticalBarSide: "left",
            portraitBottomSide: nil, verticalBarLayout: VerticalBarViewportLayout(frame: rail, statusBar: nil),
            reservedRegions: [hinge!, crossHinge!, notch!])
        checkDelivery(snapshot)
        let encoded = try JSONEncoder().encode(snapshot)
        let json = try JSONSerialization.jsonObject(with: encoded) as! [String: Any]
        precondition(json["windowAspectRatio"] == nil && json["portraitBottomSide"] == nil && json["documentId"] == nil)
        precondition((json["verticalBarLayout"] as? [String: Any])?["statusBar"] == nil)
        if CommandLine.arguments.count == 2 { try encoded.write(to: URL(fileURLWithPath: CommandLine.arguments[1])) }
        print("PASS reserved divisions/occlusions, bar clipping, docked keyboard, safe area, and unchanged payload")
    }

    static func checkDelivery(_ snapshot: ViewportSnapshot) {
        let first = ViewportDelivery.Scope(lifetime: 0, document: 1)
        let reloaded = ViewportDelivery.Scope(lifetime: 0, document: 2)
        let reattached = ViewportDelivery.Scope(lifetime: 1, document: 2)
        var delivery = ViewportDelivery()
        delivery.begin(sequence: 1, scope: first)
        precondition(delivery.finish(sequence: 1, in: first, written: snapshot) == .current)
        precondition(delivery.delivered == snapshot && !delivery.isInFlight)

        delivery.begin(sequence: 2, scope: first)
        delivery.invalidateBaseline()
        precondition(delivery.delivered == nil && delivery.isInFlight)
        precondition(delivery.finish(sequence: 2, in: reloaded, written: snapshot) == .stale)
        precondition(delivery.delivered == nil && !delivery.isInFlight)

        delivery.begin(sequence: 3, scope: reloaded)
        precondition(delivery.finish(sequence: 2, in: reloaded, written: snapshot) == .ignored)
        precondition(delivery.delivered == nil && delivery.isInFlight)
        delivery.invalidateBaseline()
        precondition(delivery.finish(sequence: 3, in: reattached, written: snapshot) == .stale)
        precondition(delivery.delivered == nil && !delivery.isInFlight)

        delivery.begin(sequence: 4, scope: reattached)
        precondition(delivery.finish(sequence: 4, in: reattached, written: nil) == .current)
        precondition(delivery.delivered == nil && !delivery.isInFlight)
        delivery.begin(sequence: 5, scope: reattached)
        precondition(delivery.finish(sequence: 5, in: reattached, written: snapshot) == .current)
        precondition(delivery.delivered == snapshot && !delivery.isInFlight)
        print("PASS exact viewport receipt: same document, reload, detach/reattach, duplicate callback, failure")
    }
}
