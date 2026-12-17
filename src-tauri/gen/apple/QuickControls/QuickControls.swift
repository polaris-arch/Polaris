import AppIntents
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
    /// again by itself: the system can end the provider without telling anyone. The totals of
    /// a new connection change fast and the daily reload budget is small, so the wait doubles.
    func getTimeline(in context: Context, completion: @escaping (Timeline<QuickEntry>) -> Void) {
        Task {
            let entry = QuickEntry(snapshot: await QuickConnection.snapshot())
            let policy: TimelineReloadPolicy = switch entry.snapshot.state {
            case .connected:
                .after(entry.date.addingTimeInterval(min(max(entry.date.timeIntervalSince(entry.snapshot.connectedAt ?? .distantPast), 60), 30 * 60)))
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

/// WidgetKit reloads this widget's timeline when its refresh button returns.
struct QuickRefreshIntent: AppIntent {
    static let title: LocalizedStringResource = "quick_refresh"
    static let isDiscoverable = false

    func perform() async throws -> some IntentResult { .result() }
}

/// Light and dark values from the widget design.
private enum Token {
    case surface, control, line, fg, fgDim, fgFaint, flow, ok, okWeak, warn, err, download, upload

    func color(_ scheme: ColorScheme) -> Color {
        let hex: (light: UInt32, dark: UInt32) = switch self {
        case .surface: (0xFCFDFF, 0x131A22)
        case .control: (0xE7ECF2, 0x1D252D)
        case .line: (0xC7D0DA, 0x38414B)
        case .fg: (0x18212B, 0xEEF1F5)
        case .fgDim: (0x3D4854, 0xC4CBD4)
        case .fgFaint: (0x4C5865, 0xB0B7C0)
        case .flow: (0x005297, 0x99C9FF)
        case .ok: (0x006030, 0x90DCA6)
        case .okWeak: (0xE2F6E7, 0x152F1E)
        case .warn: (0x6C4700, 0xF0BD76)
        case .err: (0x940F29, 0xFDB0B0)
        case .download: (0x00646A, 0x65D2DA)
        case .upload: (0x733F98, 0xD6B1F4)
        }
        let value = scheme == .dark ? hex.dark : hex.light
        func channel(_ shift: UInt32) -> Double { Double(value >> shift & 0xFF) / 255 }
        return Color(red: channel(16), green: channel(8), blue: channel(0))
    }
}

private struct QuickWidgetView: View {
    @Environment(\.widgetFamily) private var family
    @Environment(\.colorScheme) private var scheme
    @Environment(\.locale) private var locale
    @ScaledMetric(relativeTo: .headline) private var titleSize = 18.0
    @ScaledMetric(relativeTo: .caption) private var captionSize = 12.0
    let snapshot: QuickSnapshot

    private var medium: Bool { family == .systemMedium }
    private var caption: Double { min(captionSize, 14) }
    private var columnGap: CGFloat { medium ? 10 : 7 }
    private func color(_ token: Token) -> Color { token.color(scheme) }

    var body: some View {
        GeometryReader { bounds in
            let compact = bounds.size.height < 155
            let narrow = compact || (!medium && bounds.size.width <= 158)
            VStack(alignment: .leading, spacing: 0) {
                header
                Spacer(minLength: 2)
                statistics
                if medium {
                    modes.padding(.top, compact ? 3 : 6)
                } else {
                    footer.padding(.top, compact ? 6 : 10)
                }
            }
            .padding(.horizontal, narrow ? 11 : 16)
            .padding(.top, compact ? 11 : 16)
            .padding(.bottom, medium ? 6 : compact ? 11 : 16)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .containerBackground(color(.surface), for: .widget)
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                title
                HStack(spacing: 6) {
                    status
                    if medium, let start = snapshot.connectedAt { duration(from: start) }
                }
                .invalidatableContent()
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.trailing, 4)
            if medium, snapshot.state == .connected {
                Button(intent: QuickRefreshIntent()) {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 15, weight: .regular))
                        .foregroundStyle(color(.fgFaint))
                        .frame(width: 44, height: 34)
                        .frame(height: 44, alignment: .top)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text("quick_refresh"))
            }
            toggle
        }
    }

    private var statistics: some View {
        let totals = snapshot.traffic
        return VStack(alignment: .leading, spacing: medium ? 7 : 6) {
            HStack(spacing: columnGap) {
                statistic("wifi", "quick_non_cellular", totals.map { quickBytes($0.nonCellular) })
                statistic("cellularbars", "quick_cellular", totals.map { quickBytes($0.cellular) })
                if medium {
                    statistic("checkmark", "quick_succeeded", totals.map { count($0.connectionsSucceeded) })
                }
            }
            HStack(spacing: columnGap) {
                statistic("arrow.down", "quick_download", totals.map { quickBytes($0.download) }, tint: .download)
                statistic("arrow.up", "quick_upload", totals.map { quickBytes($0.upload) }, tint: .upload)
                if medium {
                    statistic("xmark", "quick_failed", totals.map { count($0.connectionsFailed) })
                }
            }
        }
        .invalidatableContent()
    }

    private func statistic(_ symbol: String, _ label: LocalizedStringKey, _ value: String?, tint: Token = .fgFaint) -> some View {
        let size = caption + (medium ? 1 : 0)
        let number = Text(verbatim: value.map { "\u{2066}" + $0 + "\u{2069}" } ?? "—")
            .font(.system(size: size, weight: .medium)).monospacedDigit()
        return HStack(spacing: medium ? 6 : 3) {
            Image(systemName: symbol)
                .font(.system(size: size, weight: .regular))
                .frame(width: medium ? 14 : 13)
                .foregroundStyle(color(tint))
                .accessibilityHidden(true)
            ViewThatFits(in: .horizontal) {
                number
                number.fontWidth(.condensed).minimumScaleFactor(11 / size)
            }
            .foregroundStyle(color(.fg)).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(label))
        .accessibilityValue(value.map { Text(verbatim: $0) } ?? Text("quick_unavailable"))
    }

    private var modes: some View {
        VStack(spacing: 0) {
            Rectangle().fill(color(.line).opacity(0.7)).frame(height: 1).accessibilityHidden(true)
            HStack(spacing: columnGap) {
                ForEach(["smart", "global", "direct"], id: \.self) { mode in
                    let active = mode == snapshot.routing
                    Button(intent: QuickRoutingIntent(mode: mode)) {
                        Text(routing(mode))
                            .font(.system(size: caption + 0.5, weight: active ? .semibold : .medium))
                            .foregroundStyle(color(active ? .flow : .fgDim))
                            .lineLimit(1).minimumScaleFactor(11 / (caption + 0.5))
                            .overlay(alignment: .bottom) {
                                if active {
                                    Capsule().fill(color(.flow)).frame(height: 2).offset(y: 5)
                                        .accessibilityHidden(true)
                                }
                            }
                            .widgetAccentable(active)
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(active ? .isSelected : [])
                }
            }
        }
        .invalidatableContent()
    }

    private var footer: some View {
        HStack(alignment: .firstTextBaseline, spacing: 4) {
            if let mode = snapshot.routing {
                Text(routing(mode)).font(.system(size: caption, weight: .semibold))
                    .lineLimit(1).minimumScaleFactor(11 / caption)
                    .foregroundStyle(color(.flow)).widgetAccentable()
            }
            Spacer(minLength: 0)
            if let start = snapshot.connectedAt { duration(from: start) }
        }
    }

    private func routing(_ mode: String) -> LocalizedStringKey { LocalizedStringKey("quick_routing_" + mode) }

    private func count(_ value: UInt64) -> String {
        if value < 10_000 { return value.formatted(.number.grouping(.never).locale(locale)) }
        return value.formatted(.number.notation(.compactName).precision(.significantDigits(1...3)).locale(locale))
    }

    private func duration(from start: Date) -> some View {
        Text(start, style: .timer)
            .font(.system(size: caption)).monospacedDigit().foregroundStyle(color(.fgFaint))
            .lineLimit(1).minimumScaleFactor(11 / caption)
            .environment(\.layoutDirection, .leftToRight)
            .accessibilityLabel(Text("quick_duration"))
            .accessibilityValue(Text(start, style: .timer))
    }

    private var status: some View {
        let (dot, label): (Token, LocalizedStringKey) = switch snapshot.state {
        case .connected: (.ok, "quick_connected")
        case .connecting: (.warn, "quick_connecting")
        case .disconnecting: (.warn, "quick_disconnecting")
        case .disconnected: (.fgFaint, "quick_disconnected")
        case .needsApp: (snapshot.lastStartFailed ? .err : .warn, "quick_needs_app")
        }
        let text = Text(label).font(.system(size: caption, weight: .medium))
        return HStack(spacing: medium ? 6 : 4) {
            Circle().fill(color(dot)).frame(width: 7, height: 7).accessibilityHidden(true)
            ViewThatFits(in: .horizontal) {
                text
                text.fontWidth(.condensed).minimumScaleFactor(11 / caption)
            }
            .foregroundStyle(color(.fgDim)).lineLimit(snapshot.state == .needsApp && !medium ? 2 : 1)
        }
        .accessibilityHint(snapshot.lastStartFailed ? Text("quick_start_failed") : Text(verbatim: ""))
    }

    /// Without a node to name, the widget still says what it opens.
    private var title: some View {
        let name = switch snapshot.exit {
        case "auto": Text("quick_auto_node")
        case "direct": Text("quick_routing_direct")
        case "block": Text("quick_exit_block")
        default: snapshot.node.map { Text(verbatim: $0) }
        }
        return (name ?? Text(verbatim: "Polaris"))
            .font(.system(size: medium ? min(titleSize, 23) : min(titleSize - 2, 19), weight: .semibold))
            .foregroundStyle(color(.fg)).lineLimit(medium ? 1 : 2).privacySensitive(name != nil)
    }

    /// The button does what the widget shows, even when that picture has become stale.
    @ViewBuilder private var toggle: some View {
        // `QuickToggleIntent` judges again at the tap, but only opens the App from iOS 18.2 on.
        let handsOver = if #available(iOS 18.2, *) { true } else { false }
        switch snapshot.state {
        case .needsApp where !handsOver:
            Button(intent: OpenPolarisIntent(connect: true, reason: "")) { face("power", "quick_needs_app", .fg) }
                .buttonStyle(.plain)
        case .disconnected, .needsApp:
            Button(intent: QuickToggleIntent(connect: true)) {
                face("power", snapshot.state == .needsApp ? "quick_needs_app" : "quick_connect", .fg)
            }
            .buttonStyle(.plain)
        default:
            Button(intent: QuickToggleIntent(connect: false)) {
                face("stop", "quick_disconnect", snapshot.state == .connected ? .ok : .warn)
            }
            .buttonStyle(.plain)
        }
    }

    private func face(_ symbol: String, _ label: LocalizedStringKey, _ tint: Token) -> some View {
        let on = snapshot.state == .connected
        let size: CGFloat = medium ? 34 : 30
        let shape = RoundedRectangle(cornerRadius: medium ? 10 : 9)
        return Image(systemName: symbol).font(.system(size: medium ? 18 : 16, weight: .regular))
            .foregroundStyle(color(tint))
            .invalidatableContent()
            .frame(width: size, height: size)
            .background(color(on ? .okWeak : .control), in: shape)
            .overlay(shape.strokeBorder(on ? color(.ok).opacity(0.38) : color(.line)))
            .frame(width: 44, height: 44, alignment: .topTrailing)
            .contentShape(Rectangle())
            .accessibilityLabel(Text(label))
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
