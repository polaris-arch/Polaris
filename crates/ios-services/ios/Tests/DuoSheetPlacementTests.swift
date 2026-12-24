import Foundation

/// Compile with platform/ios/ui/DuoSheetPlacement.swift.
@main
struct DuoSheetPlacementTests {
    static func main() {
        let vertical = CGRect(x: 400, y: 20, width: 0, height: 560)
        let horizontal = CGRect(x: 20, y: 300, width: 760, height: 0)
        let laterHorizontal = CGRect(x: 20, y: 450, width: 760, height: 0)
        let square = CGRect(x: 200, y: 200, width: 24, height: 24)

        func withoutBook(_ divisions: [CGRect]) -> DuoSheetPlacement {
            DuoSheetPlacement.resolve(divisions: divisions[...]) {
                preconditionFailure("No book fold must not read the press or bar edge")
            }
        }
        precondition(withoutBook([]) == .center)
        precondition(withoutBook([square]) == .center)
        precondition(withoutBook([horizontal]) == .automatic)
        precondition(withoutBook([vertical, horizontal]) == .automatic)
        precondition(DuoSheetPlacement.horizontalFold(in: [vertical, horizontal, laterHorizontal][...]) == horizontal)
        precondition(DuoSheetPlacement.horizontalFold(in: [vertical][...]) == nil)

        func pressed(_ x: CGFloat, leftToRight: Bool) -> DuoSheetPlacement {
            DuoSheetPlacement.resolve(divisions: [square, vertical][...]) { .pressed(x: x, leftToRight: leftToRight) }
        }
        precondition(pressed(300, leftToRight: true) == .leading)
        precondition(pressed(600, leftToRight: true) == .trailing)
        precondition(pressed(300, leftToRight: false) == .trailing)
        precondition(pressed(600, leftToRight: false) == .leading)
        precondition(pressed(400, leftToRight: true) == .trailing)
        precondition(pressed(400, leftToRight: false) == .leading)
        precondition(DuoSheetPlacement.resolve(divisions: [vertical][...]) { .besideBar(leading: true) } == .leading)
        precondition(DuoSheetPlacement.resolve(divisions: [vertical][...]) { .besideBar(leading: false) } == .trailing)
        precondition(DuoSheetPlacement.resolve(divisions: [vertical][...]) { nil } == .automatic)
        print("PASS existing native sheet placement: book anchors, zero-thickness folds, RTL and unknown placement")
    }
}
