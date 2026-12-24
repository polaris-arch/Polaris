import Foundation

/// A native sheet's placement in its current UIKit coordinate space. The
/// presenter supplies only real active divisions, not windows or documents.
enum DuoSheetPlacement: Equatable {
    case automatic, center, leading, trailing

    enum BookAnchor {
        case pressed(x: CGFloat, leftToRight: Bool)
        case besideBar(leading: Bool)
    }

    static func horizontalFold(in divisions: ArraySlice<CGRect>) -> CGRect? {
        divisions.first { $0.width > $0.height }
    }

    static func resolve(divisions: ArraySlice<CGRect>, bookAnchor: () -> BookAnchor?) -> Self {
        if horizontalFold(in: divisions) != nil { return .automatic }
        guard let fold = divisions.first(where: { $0.height > $0.width }) else { return .center }
        guard let anchor = bookAnchor() else { return .automatic }
        switch anchor {
        case .pressed(let x, let leftToRight):
            return (x < fold.midX) == leftToRight ? .leading : .trailing
        case .besideBar(let leading):
            return leading ? .leading : .trailing
        }
    }
}
