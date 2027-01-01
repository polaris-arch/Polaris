#if canImport(CoreGraphics)
import CoreGraphics
#else
import Foundation
#endif

/// Compile with platform/ios/ui/ViewportGeometry.swift.
@main
struct ViewportGeometryTests {
    static func main() {
        let bounds = CGRect(x: 40, y: 80, width: 800, height: 600)
        let nativeHinge = ActiveReservedViewportRegion(kind: .division, frame: CGRect(x: 400, y: 20, width: 0, height: 750))
        let wideRight = ViewportGeometry.contentPanes(in: bounds, avoiding: [nativeHinge], leftToRight: true)
        precondition(wideRight.verticalDivision && wideRight.reading?.minX == 400 && wideRight.reading?.maxX == 840)
        let centeredHinge = ActiveReservedViewportRegion(kind: .division,
            frame: CGRect(x: 430, y: 20, width: 20, height: 750))
        let leftReading = ViewportGeometry.contentPanes(in: bounds, avoiding: [centeredHinge], leftToRight: true)
        let rightReading = ViewportGeometry.contentPanes(in: bounds, avoiding: [centeredHinge], leftToRight: false)
        precondition(leftReading.verticalDivision && leftReading.reading?.maxX == 430)
        precondition(rightReading.verticalDivision && rightReading.reading?.minX == 450)
        let crossHinge = ActiveReservedViewportRegion(kind: .division,
            frame: CGRect(x: 0, y: 390, width: 900, height: 0))
        let above = ViewportGeometry.contentPanes(in: bounds, avoiding: [crossHinge], leftToRight: true)
        precondition(!above.verticalDivision && above.reading?.maxY == 390)
        let tabletop = ActiveReservedViewportRegion(kind: .division,
            frame: CGRect(x: 0, y: 340, width: 900, height: 0))
        let upper = ViewportGeometry.upperTabletopPane(in: bounds, above: tabletop.frame,
            avoiding: [tabletop], leftToRight: true)
        precondition(upper == CGRect(x: 40, y: 80, width: 800, height: 260))
        precondition(ViewportGeometry.upperTabletopPane(in: bounds, above: .zero,
            avoiding: [], leftToRight: true) == nil)
        let upperFold = ActiveReservedViewportRegion(kind: .division,
            frame: CGRect(x: 0, y: 340, width: 900, height: 20))
        let keyboard = ActiveReservedViewportRegion(kind: .occlusion,
            frame: CGRect(x: 40, y: 330, width: 800, height: 350))
        let recovery = ViewportGeometry.contentPanes(in: bounds, avoiding: [keyboard, upperFold], leftToRight: true)
        precondition(recovery.reading == CGRect(x: 40, y: 80, width: 800, height: 250))
        let notch = ActiveReservedViewportRegion(kind: .occlusion,
            frame: CGRect(x: 25, y: 50, width: 85, height: 60))
        let below = ViewportGeometry.contentPanes(in: bounds, avoiding: [notch], leftToRight: true)
        precondition(below.reading?.minY == 110 && below.reading?.width == bounds.width)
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
        let tall = CGRect(x: 0, y: 0, width: 592, height: 834)
        precondition(ViewportGeometry.appNavigationRail(in: bounds, tablet: true,
            compactPhone: false, phoneRailSide: 0) == 1)
        precondition(ViewportGeometry.appNavigationRail(in: tall, tablet: true,
            compactPhone: false, phoneRailSide: 0) == 0)
        precondition(ViewportGeometry.appNavigationRail(in: tall, tablet: false,
            compactPhone: false, phoneRailSide: 0) == nil)
        precondition(ViewportGeometry.appNavigationRail(in: bounds, tablet: false,
            compactPhone: false, phoneRailSide: -1) == -1)
    }
}
