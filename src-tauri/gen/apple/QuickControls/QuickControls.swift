import SwiftUI
import WidgetKit

@main
struct QuickControls: WidgetBundle {
    var body: some Widget {
        QuickWidget()
        if #available(iOS 18.0, *) { QuickControl() }
    }
}

private struct QuickEntry: TimelineEntry {
    let date = Date()
    let snapshot: QuickSnapshot
}

private struct QuickTimeline: TimelineProvider {
    func placeholder(in context: Context) -> QuickEntry { QuickEntry(snapshot: QuickSnapshot(state: .disconnected)) }

    func getSnapshot(in context: Context, completion: @escaping (QuickEntry) -> Void) {
        Task { completion(QuickEntry(snapshot: await QuickConnection.snapshot())) }
    }

    /// The provider and the App reload after every change. A connected widget also looks
    /// again by itself: the system can end the provider without telling anyone.
    func getTimeline(in context: Context, completion: @escaping (Timeline<QuickEntry>) -> Void) {
        Task {
            let entry = QuickEntry(snapshot: await QuickConnection.snapshot())
            let policy: TimelineReloadPolicy = switch entry.snapshot.state {
            case .connected: .after(entry.date.addingTimeInterval(30 * 60))
            case .connecting, .disconnecting: .after(entry.date.addingTimeInterval(10))
            case .disconnected, .needsApp: .never
            }
            completion(Timeline(entries: [entry], policy: policy))
        }
    }
}

private struct QuickWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "QuickWidget", provider: QuickTimeline()) { QuickWidgetView(snapshot: $0.snapshot) }
            .configurationDisplayName("quick_widget_small")
            .supportedFamilies([.systemSmall, .systemMedium])
            .contentMarginsDisabled()
    }
}

@available(iOS 18.0, *)
private struct QuickControl: ControlWidget {
    private struct Provider: ControlValueProvider {
        let previewValue = QuickState.disconnected
        func currentValue() async throws -> QuickState { await QuickConnection.snapshot().state }
    }

    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: "QuickControl", provider: Provider()) { state in
            ControlWidgetToggle("Polaris", isOn: state == .connected || state == .connecting,
                                action: QuickToggleIntent()) { on in
                Label(on ? "quick_connected" : state == .needsApp ? "quick_needs_app" : "quick_disconnected",
                      systemImage: "power")
            }
        }
        .displayName("quick_widget_small")
    }
}

/// Light and dark values of `ui/src/styles/tokens.css`. Widgets are drawn outside
/// the web view and cannot read them; `mobile-token-parity.test.ts` compares both.
private enum Token {
    case surface, fg, fgDim, fgFaint, flow, flowWeak, aurora, warn, err, errWeak

    func color(_ scheme: ColorScheme) -> Color {
        let hex: (light: UInt32, dark: UInt32) = switch self {
        case .surface: (0xFCFDFF, 0x131A22)
        case .fg: (0x18212B, 0xEEF1F5)
        case .fgDim: (0x3D4854, 0xC4CBD4)
        case .fgFaint: (0x4C5865, 0xB0B7C0)
        case .flow: (0x0062B2, 0x7EBBFF)
        case .flowWeak: (0xE2EFFF, 0x172C42)
        case .aurora: (0x006F5C, 0x64B9A3)
        case .warn: (0x6C4700, 0xF0BD76)
        case .err: (0x940F29, 0xFDB0B0)
        case .errWeak: (0xFFEBEA, 0x3C1F1F)
        }
        let value = scheme == .dark ? hex.dark : hex.light
        func channel(_ shift: UInt32) -> Double { Double(value >> shift & 0xFF) / 255 }
        return Color(red: channel(16), green: channel(8), blue: channel(0))
    }
}

private struct QuickWidgetView: View {
    @Environment(\.widgetFamily) private var family
    @Environment(\.colorScheme) private var scheme
    let snapshot: QuickSnapshot

    private func color(_ token: Token) -> Color { token.color(scheme) }

    var body: some View {
        Group {
            if family == .systemMedium { medium } else { small }
        }
        .padding(12) // --sp-3
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .containerBackground(color(.surface), for: .widget)
    }

    private var small: some View {
        VStack(alignment: .leading, spacing: 4) {
            status
            node.font(.system(size: 16, weight: .bold))
            Spacer(minLength: 0)
            toggle.frame(maxWidth: .infinity, alignment: .trailing)
        }
    }

    private var medium: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 8) {
                        status
                        if let start = snapshot.connectedAt {
                            Text(start, style: .timer).font(.system(size: 13)).monospacedDigit()
                                .foregroundStyle(color(.fgDim)).lineLimit(1)
                        }
                    }
                    node.font(.system(size: 18, weight: .bold))
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                toggle
            }
            Spacer(minLength: 0)
            if let traffic = snapshot.traffic {
                Text("quick_session \(quickBytes(traffic[0])) \(quickBytes(traffic[1]))")
                    .font(.system(size: 12)).monospacedDigit().foregroundStyle(color(.fgDim)).lineLimit(1)
            }
        }
    }

    private var status: some View {
        let (dot, label): (Token, LocalizedStringKey) = switch snapshot.state {
        case .connected: (.aurora, "quick_connected")
        case .connecting: (.flow, "quick_connecting")
        case .disconnecting: (.flow, "quick_disconnecting")
        case .disconnected: (.fgFaint, "quick_disconnected")
        case .needsApp: (.warn, "quick_needs_app")
        }
        return HStack(spacing: 8) {
            Circle().fill(color(dot)).frame(width: 8, height: 8).accessibilityHidden(true)
            Text(label).font(.system(size: 13)).foregroundStyle(color(.fgDim)).lineLimit(2)
            if let routing = snapshot.routing {
                Text(LocalizedStringKey(routing)).font(.system(size: 11)).foregroundStyle(color(.flow)).lineLimit(1)
                    .padding(.horizontal, 7).padding(.vertical, 2)
                    .background(color(.flowWeak), in: Capsule()).fixedSize()
            }
        }
    }

    @ViewBuilder private var node: some View {
        if let name = snapshot.automatic ? Text("quick_auto_node") : snapshot.node.map({ Text(verbatim: $0) }) {
            name.foregroundStyle(color(.fg)).lineLimit(1).privacySensitive()
        }
    }

    /// The button does what the widget shows, even when that picture has become stale.
    @ViewBuilder private var toggle: some View {
        switch snapshot.state {
        case .needsApp: Button(intent: OpenPolarisIntent()) { power }.buttonStyle(.plain)
        case .disconnected: Button(intent: QuickToggleIntent(connect: true)) { power }.buttonStyle(.plain)
        default: Button(intent: QuickToggleIntent(connect: false)) { stop }.buttonStyle(.plain)
        }
    }

    private var power: some View {
        Image(systemName: "power").font(.system(size: 20, weight: .medium)).foregroundStyle(color(.flow))
            .frame(width: 48, height: 48).background(color(.flowWeak), in: Circle())
            .accessibilityLabel(Text("quick_connect"))
    }

    private var stop: some View {
        Image(systemName: "stop").font(.system(size: 20, weight: .medium)).foregroundStyle(color(.err))
            .frame(width: 48, height: 48).background(color(.errWeak), in: Circle())
            .accessibilityLabel(Text("quick_disconnect"))
    }
}

/// Same shape as the App's `fmtBytes`: powers of 1024 and three significant digits.
private func quickBytes(_ bytes: UInt64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = Double(bytes), unit = 0
    while value >= 1024, unit < units.count - 1 { value /= 1024; unit += 1 }
    let digits = unit == 0 || value >= 100 ? 0 : value >= 10 ? 1 : 2
    return String(format: "%.\(digits)f ", locale: Locale(identifier: "en_US_POSIX"), value) + units[unit]
}
