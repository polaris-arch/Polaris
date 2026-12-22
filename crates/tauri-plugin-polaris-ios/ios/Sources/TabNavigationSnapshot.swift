/// Native navigation request values. Acceptance checks shape only; the
/// platform adapter still authorizes a live window and document generation.
struct TabNavigationSnapshot: Decodable {
    struct Item: Decodable {
        let id: String
        let title: String
        let indicator: Indicator?

        enum Indicator: String, Decodable { case connected, error }
    }

    struct PageAction: Decodable {
        struct Item: Decodable {
            enum Kind: String, Decodable {
                case back, close, add, more, catalog, url, collapse, previous, next, routing, commands

                var symbol: String {
                    switch self {
                    case .back: return "chevron.backward"
                    case .close: return "xmark"
                    case .add: return "plus"
                    case .more, .commands: return "ellipsis"
                    case .catalog: return "books.vertical"
                    case .url: return "link"
                    case .collapse: return "chevron.up"
                    case .previous: return "chevron.backward"
                    case .next: return "chevron.forward"
                    case .routing: return "arrow.triangle.branch"
                    }
                }
            }

            let kind: Kind
            let label: String
            let disabled: Bool
            let value: String?
        }

        enum Placement: String, Decodable {
            case bottomCompanion = "bottom-companion"
            case overlayDismiss = "overlay-dismiss"
        }

        let id: String
        let rtl: Bool
        let items: [Item]
        let placement: Placement?

        func accepts(on selected: String) -> Bool {
            guard !id.isEmpty, items.allSatisfy({ !$0.label.isEmpty }) else { return false }
            if placement == .bottomCompanion {
                guard items.count == 1 else { return false }
                if items[0].kind == .back { return selected == "settings" }
                guard [.routing, .commands, .more, .add].contains(items[0].kind) else { return false }
            }
            if placement == .overlayDismiss { return items.map(\.kind) == [.back] || items.map(\.kind) == [.close] }
            switch items.map(\.kind) {
            case [.back], [.close]: return true
            case [.routing]: return selected == "home"
            case [.commands]: return selected == "nodes" || selected == "rules"
            case [.more], [.collapse]: return selected == "connections"
            case [.add]: return selected == "rules"
            case [.back, .add]: return selected == "rules"
            case [.add, .more]: return selected == "nodes" || selected == "rules"
            case [.url, .catalog]: return selected == "rules"
            case [.more, .next, .previous]:
                return selected == "connections" && items[1].value?.isEmpty == false && items[1].value == items[2].value
            default: return false
            }
        }
    }

    struct SheetBackdrop: Decodable {
        struct Footer: Decodable {
            let color: UInt32
            let left: Double
            let right: Double
        }

        let dimmed: UInt32
        let footer: Footer?
    }

    /// The Web sheet that UIKit presents on a foldable. Its state, drafts and
    /// nested layers stay in the document; only the chrome below is native.
    struct Card: Decodable {
        struct Button: Decodable {
            let label: String
            let disabled: Bool
            let danger: Bool
        }

        let title: String
        let back: Bool?
        let close: Button
        let cancel: Button?
        let submit: Button?
        let height: Double
        let color: UInt32
        /// Where the page was pressed. Absent when a bar button opened the card.
        let x: Double?
    }

    enum Theme: String, Decodable {
        case system, light, dark

    }

    let items: [Item]
    let selected: String
    let visible: Bool
    let locked: Bool
    let documentId: String
    let uiTheme: Theme
    let pageAction: PageAction?
    let sheetBackdrop: SheetBackdrop?
    let card: Card?

    private static let symbols = [
        "home": "house",
        "nodes": "server.rack",
        "rules": "arrow.triangle.branch",
        "connections": "waveform.path.ecg",
        "settings": "gearshape",
    ]

    static func symbol(for id: String) -> String? { symbols[id] }

    func accepts() -> Bool {
        let ids = Set(items.map(\.id))
        return items.count == Self.symbols.count && ids == Set(Self.symbols.keys) &&
            ids.contains(selected) && items.allSatisfy { !$0.title.isEmpty } &&
            (pageAction?.accepts(on: selected) ?? true)
    }
}
