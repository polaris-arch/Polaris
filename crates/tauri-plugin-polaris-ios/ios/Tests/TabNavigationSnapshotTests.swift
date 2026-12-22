import Foundation

/// Compile with Sources/TabNavigationSnapshot.swift; no UIKit/WK test host.
@main
struct TabNavigationSnapshotTests {
    private typealias Object = [String: Any]

    private static func snapshot(_ raw: Object) throws -> TabNavigationSnapshot {
        try JSONDecoder().decode(TabNavigationSnapshot.self, from: JSONSerialization.data(withJSONObject: raw))
    }

    private static func accepts(_ raw: Object) -> Bool {
        (try? snapshot(raw).accepts()) ?? false
    }

    static func main() throws {
        let items = ["home", "nodes", "rules", "connections", "settings"].map { id -> Object in
            ["id": id, "title": id, "indicator": id == "home" ? "connected" : NSNull()]
        }
        let base: Object = [
            "items": items, "selected": "rules", "visible": false, "locked": true,
            "documentId": "not-a-window-receipt", "uiTheme": "dark",
            "pageAction": NSNull(), "sheetBackdrop": NSNull()
        ]
        let decoded = try snapshot(base)
        precondition(decoded.accepts() && decoded.documentId == "not-a-window-receipt")
        precondition(decoded.locked && !decoded.visible && decoded.uiTheme == .dark)
        precondition(decoded.pageAction == nil && decoded.sheetBackdrop == nil && decoded.card == nil)
        precondition(TabNavigationSnapshot.symbol(for: "home") == "house" && TabNavigationSnapshot.symbol(for: "legacy") == nil)
        precondition(accepts(base.merging(["items": Array(items.reversed())]) { _, new in new }))

        let next: Object = ["kind": "next", "label": "下一页", "disabled": false, "value": "stable"]
        let previous: Object = ["kind": "previous", "label": "上一页", "disabled": true, "value": "stable"]
        let more: Object = ["kind": "more", "label": "更多", "disabled": false]
        var pager = base
        pager["selected"] = "connections"
        pager["pageAction"] = ["id": "pager", "rtl": true, "items": [more, next, previous]]
        let decodedPager = try snapshot(pager)
        precondition(decodedPager.accepts() && decodedPager.pageAction?.items.last?.disabled == true)

        for replacement in [
            base.merging(["selected": "unknown"]) { _, new in new },
            base.merging(["items": Array(items.dropLast()) + [items[0]]]) { _, new in new },
            base.merging(["items": Array(items.dropLast()) + [["id": "settings", "title": ""]]]) { _, new in new },
            base.merging(["uiTheme": "unknown"]) { _, new in new },
            base.merging(["pageAction": ["id": "dismiss", "rtl": false, "placement": "overlay-dismiss", "items": [more]]]) { _, new in new },
            pager.merging(["pageAction": ["id": "pager", "rtl": true, "items": [more, next, previous.merging(["value": "foreign"]) { _, new in new }]]]) { _, new in new },
            pager.merging(["selected": "settings"]) { _, new in new },
            pager.merging(["pageAction": ["id": "", "rtl": true, "items": [more, next, previous]]]) { _, new in new },
        ] {
            precondition(!accepts(replacement))
        }

        var malformed = base
        malformed.removeValue(forKey: "documentId")
        precondition(!accepts(malformed))
        if CommandLine.arguments.count == 2 {
            let bytes = try Data(contentsOf: URL(fileURLWithPath: CommandLine.arguments[1]))
            let wire = try JSONDecoder().decode(TabNavigationSnapshot.self, from: bytes)
            precondition(wire.accepts() && wire.documentId == "rust-wire")
            precondition(wire.items[0].indicator == .connected && wire.card?.close.label == "关闭")
        }
        print("PASS native navigation payload decode and shape gates (window/document ownership remains outside the model)")
    }
}
