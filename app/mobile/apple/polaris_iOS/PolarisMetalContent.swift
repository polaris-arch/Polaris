import Metal
import QuartzCore
import UIKit

private func releaseRenderView(_ address: UInt) {
    MainActor.assumeIsolated {
        Unmanaged<UIView>.fromOpaque(UnsafeRawPointer(bitPattern: address)!).release()
    }
}

private func queueOnUIKit(_ context: UInt, _ run: @escaping @convention(c) (UInt) -> Void) {
    DispatchQueue.main.async { run(context) }
}

private func copyToUIKitPasteboard(_ bytes: UnsafePointer<UInt8>, _ count: Int) {
    MainActor.assumeIsolated {
        guard UIApplication.shared.applicationState == .active,
              let text = String(bytes: UnsafeBufferPointer(start: bytes, count: count), encoding: .utf8) else { return }
        UIPasteboard.general.string = text
    }
}

@MainActor
private final class PolarisAccessibleElement: UIAccessibilityElement {
    enum Flag {
        static let enabled: UInt8 = 1
        static let selected: UInt8 = 2
        static let focused: UInt8 = 4
        static let activate: UInt8 = 8
        static let increment: UInt8 = 16
        static let decrement: UInt8 = 32
    }

    weak var owner: PolarisMetalContent?
    var id: UInt64 = 0
    var epoch: UInt64 = 0
    var flags: UInt8 = 0
    var isInput = false

    func invalidate() {
        owner = nil
        flags = 0
        accessibilityLabel = nil
        accessibilityValue = nil
        isAccessibilityElement = false
    }

    override func accessibilityActivate() -> Bool {
        flags & Flag.activate != 0 && owner?.performAccessibility(id: id, epoch: epoch, action: 0) == true
    }

    override func accessibilityIncrement() {
        if flags & Flag.increment != 0 { _ = owner?.performAccessibility(id: id, epoch: epoch, action: 1) }
    }

    override func accessibilityDecrement() {
        if flags & Flag.decrement != 0 { _ = owner?.performAccessibility(id: id, epoch: epoch, action: 2) }
    }
}

private enum PolarisAccessibilityRole: UInt8 {
    case text = 1, button, choice, input, image, adjustable, progress
}

private struct PolarisAccessibilityRecord: Sendable {
    let id: UInt64
    let frame: CGRect
    let role: UInt8
    let flags: UInt8
    let label: String
    let value: String
}

@MainActor
private final class PolarisAccessibilitySnapshot {
    var records: [PolarisAccessibilityRecord] = []

    nonisolated static let receive: @convention(c) (UInt, PolarisSlintElement) -> Void = { context, record in
        let received = PolarisAccessibilityRecord(
            id: record.id,
            frame: CGRect(x: CGFloat(record.frame.x), y: CGFloat(record.frame.y),
                          width: CGFloat(record.frame.width), height: CGFloat(record.frame.height)),
            role: record.role, flags: record.flags,
            label: String(decoding: UnsafeBufferPointer(start: record.label, count: record.label_len), as: UTF8.self),
            value: String(decoding: UnsafeBufferPointer(start: record.value, count: record.value_len), as: UTF8.self)
        )
        MainActor.assumeIsolated {
            let snapshot = Unmanaged<PolarisAccessibilitySnapshot>
                .fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeUnretainedValue()
            snapshot.records.append(received)
        }
    }
}

/// Native text storage gives UIKit the real selection, dictation, marked text,
/// keyboard traits and undo manager. Slint remains the displayed field and
/// the committed text authority.
@MainActor
private final class PolarisTextInput: NSObject, UITextViewDelegate, @MainActor UIEditMenuInteractionDelegate, UIGestureRecognizerDelegate {
    private final class Editor: UITextView {
        weak var owner: PolarisTextInput?
        weak var field: PolarisAccessibleElement?

        // The backing view tracks the caret. Its accessible bounds must track
        // the entire Slint field, including when UIKit moves the sheet.
        override var accessibilityFrame: CGRect {
            get {
                guard let field, let superview else { return super.accessibilityFrame }
                return UIAccessibility.convertToScreenCoordinates(field.accessibilityFrameInContainerSpace, in: superview)
            }
            set { super.accessibilityFrame = newValue }
        }

        override func point(inside point: CGPoint, with event: UIEvent?) -> Bool {
            // UIKit owns keyboard interaction; app content gestures go to Slint.
            false
        }

        override func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
            super.setMarkedText(markedText, selectedRange: selectedRange)
            owner?.queueChange()
        }

        override func unmarkText() {
            super.unmarkText()
            owner?.queueChange()
        }

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            let unhandled = presses.filter { press in
                guard let key = press.key else { return true }
                return owner?.forwardFieldNavigation(key) != true
            }
            if !unhandled.isEmpty { super.pressesBegan(Set(unhandled), with: event) }
        }
    }

    private let editor = Editor()
    private lazy var editMenu = UIEditMenuInteraction(delegate: self)
    private var attachment: UInt64 = 0
    private var revision: UInt64 = 0
    private var focus: UInt64 = 0
    private var queued: UInt64?
    private var synchronizing = false
    private var repair = false
    private var singleLine = false
    private var authority = ""
    private var submittedText: String?

    override init() {
        super.init()
        editor.owner = self
        editor.delegate = self
        editor.backgroundColor = .clear
        editor.textColor = .clear
        editor.tintColor = .clear
        editor.isScrollEnabled = false
        editor.textContainerInset = .zero
        editor.clipsToBounds = true
        editor.isAccessibilityElement = false
    }

    var isEditing: Bool { editor.isFirstResponder }
    var navigateField: ((UIKey) -> Bool)?

    func accessibilityTarget(_ item: PolarisAccessibleElement) -> NSObject {
        guard item.isInput, isEditing, item.flags & PolarisAccessibleElement.Flag.focused != 0,
              item.accessibilityFrameInContainerSpace.intersects(editor.frame) else { return item }
        editor.field = item
        editor.isAccessibilityElement = true
        editor.accessibilityLabel = item.accessibilityLabel
        return editor
    }

    private func forwardFieldNavigation(_ key: UIKey) -> Bool {
        switch key.keyCode {
        case .keyboardEscape:
            // Leave Escape to UIKit while an IME composition is active.
            guard key.modifierFlags.isEmpty, editor.markedTextRange == nil else { return false }
        case .keyboardTab:
            guard singleLine,
                  key.modifierFlags.intersection([.alternate, .command, .control]).isEmpty else { return false }
        default:
            return false
        }
        finishComposition()
        return navigateField?(key) == true
    }

    func install(in view: UIView) {
        view.addSubview(editor)
        view.addInteraction(editMenu)
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(presentEditMenu))
        hold.delegate = self
        view.addGestureRecognizer(hold)
    }

    func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        guard let view = gestureRecognizer.view, focus != 0, editor.isFirstResponder else { return false }
        // Do not consume long presses on other controls when a field was
        // previously focused. The menu belongs to the current visible caret.
        return editor.frame.insetBy(dx: -22, dy: -8).contains(gestureRecognizer.location(in: view))
    }

    @objc private func presentEditMenu(_ gesture: UILongPressGestureRecognizer) {
        guard gesture.state == .began, let view = gesture.view, focus != 0, editor.isFirstResponder else { return }
        let point = gesture.location(in: view)
        finishComposition()
        editMenu.presentEditMenu(with: UIEditMenuConfiguration(identifier: NSNumber(value: focus), sourcePoint: point))
    }

    func editMenuInteraction(_ interaction: UIEditMenuInteraction,
                             menuFor configuration: UIEditMenuConfiguration,
                             suggestedActions: [UIMenuElement]) -> UIMenu? {
        guard focus != 0, editor.isFirstResponder,
              let host = editor.superview,
              let token = configuration.identifier as? NSNumber,
              token.uint64Value == focus, host.window?.windowScene?.activationState == .foregroundActive else {
            return UIMenu(children: [])
        }
        // UIKit's own target resolves Cut/Copy/Paste to the TextKit responder.
        // The host does not read UIPasteboard or reconstruct native selection.
        return nil
    }

    func poll(attachment: UInt64) {
        self.attachment = attachment
        let context = UInt(bitPattern: Unmanaged.passUnretained(self).toOpaque())
        polaris_ios_ime_poll(attachment, revision, context, Self.receive)
    }

    private nonisolated static let receive: @convention(c) (UInt, PolarisImeSnapshot) -> Void = { context, snapshot in
        MainActor.assumeIsolated {
            let owner = Unmanaged<PolarisTextInput>.fromOpaque(UnsafeRawPointer(bitPattern: context)!).takeUnretainedValue()
            owner.apply(snapshot)
        }
    }

    private func apply(_ snapshot: PolarisImeSnapshot) {
        revision = snapshot.revision
        guard snapshot.focus != 0 else { close(); return }
        let newFocus = focus != snapshot.focus
        if newFocus { close() }
        focus = snapshot.focus
        let text = String(decoding: UnsafeBufferPointer(start: snapshot.text, count: snapshot.length), as: UTF8.self)
        let caret = snapshot.caret
        if [caret.x, caret.y, caret.width, caret.height].allSatisfy({ $0.isFinite }) {
            editor.frame = CGRect(x: CGFloat(caret.x), y: CGFloat(caret.y),
                                  width: max(1, CGFloat(caret.width)), height: max(1, CGFloat(caret.height)))
        }

        synchronizing = true
        defer { synchronizing = false }
        if newFocus {
            singleLine = snapshot.single_line
            editor.isSecureTextEntry = snapshot.kind == 1
            editor.textContentType = snapshot.kind == 1 ? .password : nil
            editor.keyboardType = switch snapshot.kind {
            case 2: .numberPad
            case 3: .numbersAndPunctuation
            case 4: .webSearch
            default: .default
            }
            editor.returnKeyType = snapshot.kind == 4 ? .search : .default
        }

        // A caret or layout receipt can arrive before UIKit's queued edit.
        // The previous value and the last submitted value are both compatible
        // with that edit. A different value is a new Slint-side decision.
        let acknowledgesSubmission = submittedText.map { sameText(text, $0) } ?? false
        let hasUIKitEdit = queued == focus || editor.markedTextRange != nil
        let preserveUIKit = !newFocus && !repair && hasUIKitEdit
            && (sameText(text, authority) || acknowledgesSubmission)
        if !preserveUIKit {
            queued = nil
            if editor.markedTextRange != nil { editor.unmarkText() }
            if !sameText(editor.text ?? "", text) { editor.text = text }
            if let start = editor.position(from: editor.beginningOfDocument, offset: snapshot.start),
               let end = editor.position(from: editor.beginningOfDocument, offset: snapshot.end),
               let range = editor.textRange(from: start, to: end) {
                let existing = editor.selectedTextRange.flatMap { offsets($0) }
                // Preserve TextKit's selection direction and movement state.
                if existing != (snapshot.start..<snapshot.end) {
                    editor.selectedTextRange = range
                }
            }
        }
        if !preserveUIKit || acknowledgesSubmission { submittedText = nil }
        authority = text
        repair = false
        if newFocus && !editor.becomeFirstResponder() {
            close()
            // UIKit declined focus. Let the next admitted poll read the same receipt.
            revision = 0
        }
    }

    func close() {
        editMenu.dismissMenu()
        focus = 0
        queued = nil
        repair = false
        authority = ""
        submittedText = nil
        synchronizing = true
        if editor.isFirstResponder { editor.resignFirstResponder() }
        editor.field = nil
        editor.isAccessibilityElement = false
        editor.accessibilityLabel = nil
        editor.text = nil
        synchronizing = false
    }

    func invalidate() {
        close()
        revision = 0
        attachment = 0
    }

    func finishComposition() {
        guard focus != 0 else { return }
        let hasMarkedText = editor.markedTextRange != nil
        if hasMarkedText { editor.unmarkText() }
        if hasMarkedText || queued != nil {
            queued = nil
            publish()
        }
    }

    func queueChange() {
        guard !synchronizing, focus != 0, queued != focus else { return }
        let current = focus
        queued = current
        DispatchQueue.main.async { [weak self] in
            guard let self, queued == current, focus == current else { return }
            queued = nil
            publish()
        }
    }

    private func publish(ending: Bool = false) {
        guard focus != 0, editor.isFirstResponder || ending else { return }
        let selection = editor.selectedTextRange.flatMap(offsets) ?? (ending ? endedSelection() : nil)
        guard let selection else { return }
        let marking = editor.markedTextRange
        let marked = marking.flatMap { offsets($0) }
        guard marking == nil || marked != nil else { return }
        var text = editor.text ?? ""
        let accepted = text.withUTF8 { bytes in
            polaris_ios_ime_edit(attachment, focus,
                PolarisImeEdit(text: bytes.baseAddress, length: bytes.count,
                    start: selection.lowerBound, end: selection.upperBound,
                    marked_start: marked?.lowerBound ?? 0, marked_end: marked?.upperBound ?? 0,
                    marked: marked != nil))
        }
        if accepted {
            if marking == nil { submittedText = text }
        } else {
            repair = true
            revision = 0
        }
    }

    private func endedSelection() -> Range<Int>? {
        let selected = editor.selectedRange
        let length = editor.text?.utf16.count ?? 0
        guard selected.location >= 0, selected.location <= length,
              selected.length >= 0, selected.length <= length - selected.location else { return nil }
        return selected.location..<(selected.location + selected.length)
    }

    private func offsets(_ range: UITextRange) -> Range<Int>? {
        let start = editor.offset(from: editor.beginningOfDocument, to: range.start)
        let end = editor.offset(from: editor.beginningOfDocument, to: range.end)
        guard start >= 0, end >= start else { return nil }
        return start..<end
    }

    private func sameText(_ left: String, _ right: String) -> Bool {
        // Swift's normal string equality is canonical rather than byte-wise.
        // Slint's caret protocol must retain the exact UTF-8 sequence.
        left.utf8.elementsEqual(right.utf8)
    }

    func textViewDidChange(_ textView: UITextView) { queueChange() }
    func textViewDidChangeSelection(_ textView: UITextView) { queueChange() }

    func textViewDidEndEditing(_ textView: UITextView) {
        guard !synchronizing, focus != 0 else { return }
        let endingFocus = focus
        if queued == endingFocus, textView.markedTextRange == nil,
           textView.window?.windowScene?.activationState == .foregroundActive {
            queued = nil
            publish(ending: true)
        }
        polaris_ios_ime_dismiss(attachment, endingFocus)
        close()
    }

    func textView(_ textView: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
        guard singleLine, text == "\n", textView.markedTextRange == nil else { return true }
        publish()
        polaris_ios_ime_return(attachment, focus)
        return false
    }
}

@MainActor
final class PolarisMetalContent: UIView {
    private final class RenderView: UIView {
        // Keep one backing layer across WGPU surface mounts.
        override class var layerClass: AnyClass { CAMetalLayer.self }
    }

    private final class TouchView: UIView {
        weak var owner: PolarisMetalContent?
        private var primary: UITouch?
        private var lastPoint: CGPoint?

        func cancel() {
            primary = nil
            lastPoint = nil
        }

        func cancel(under rect: CGRect) {
            guard let lastPoint, rect.contains(lastPoint) else { return }
            cancelOnSurface()
        }

        func cancelOnSurface() {
            guard let lastPoint else { return }
            cancel()
            _ = owner?.sendTouch(3, lastPoint)
        }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard primary == nil, let touch = touches.first, let owner else { return }
            let point = touch.location(in: self)
            guard owner.beginTouch(at: point, timestamp: touch.timestamp) else { return }
            primary = touch
            lastPoint = point
        }

        override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
            owner?.updateKeyboardOcclusion()
            guard let primary, touches.contains(primary) else { return }
            let point = primary.location(in: self)
            if owner?.sendTouch(1, point, timestamp: primary.timestamp) == true {
                lastPoint = point
            } else {
                cancel()
            }
        }

        override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
            owner?.updateKeyboardOcclusion()
            guard let primary, touches.contains(primary) else { return }
            cancel()
            _ = owner?.sendTouch(2, primary.location(in: self), timestamp: primary.timestamp)
        }

        override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
            guard let primary, touches.contains(primary) else { return }
            cancel()
            _ = owner?.sendTouch(3, primary.location(in: self))
        }
    }

    @MainActor
    private final class Clock: NSObject {
        weak var content: PolarisMetalContent?
        @objc func tick(_ link: CADisplayLink) { content?.paint() }
    }

    private struct Geometry: Equatable {
        let window: ObjectIdentifier
        let frame: CGRect
        let content: CGRect
        let safeBottom: CGFloat
        let compactDock: Bool
        let innerPortrait: Bool
        let railSide: Int8
        let blur: Bool
        let body: CGRect
        let tabletopHome: CGRect
        let book: [CGRect]
        let networkCard: CGRect
        let blocked: [CGRect]
        let leftToRight: Bool
        let scale: CGFloat
        let textScale: CGFloat
        let folded: Bool
        let tabletop: Bool
    }

    private enum PostureLayout: Equatable { case current, awaitingScene, awaitingContent }

    private let renderView = RenderView()

    var metalAllocatedBytes: UInt64? {
        guard let device = (renderView.layer as? CAMetalLayer)?.device else { return nil }
        return UInt64(device.currentAllocatedSize)
    }

    private let touchView = TouchView()
    private let textInput = PolarisTextInput()
    private var windowFocused = false
    private var keyboardOcclusion = CGRect.zero
    private var clock: CADisplayLink?
    private var active = false
    private var epoch: UInt64 = 0
    private var geometry: Geometry?
    private var geometryWindowFrame = CGRect.zero
    private var mountedFrameOutcome: UInt8?
    private var postureLayout: PostureLayout = .current
    private(set) var presented = false
    private var accessibleItems: [UInt64: PolarisAccessibleElement] = [:]
    private var announceFocusAfterInputSync = false

    private(set) var attachment: UInt64 = 0
    private(set) var needsRecovery = false
    var onWindowAttached: (() -> Void)?
    var shouldDrawContent: (() -> Bool)?
    var needsNodeBackdrop = false
    var onFirstFrame: (() -> Void)?
    var onFrame: (() -> Void)?
    var onReduceMotion: (() -> Void)?
    var onFailure: (() -> Void)?
    var canReceiveInput = false { didSet { updateWindowFocus() } }
    var contentAdmission: (() -> Bool)?
    // In the page's coordinates. A system sheet already fits its own safe area.
    var pageContent: CGRect?
    var compactDock = false
    var appRailSide: Int8 = 0
    var sheetCoversTabBar = false
    var tracksSheetPresses = false
    private var pressOrigin: CGPoint?

    init() {
        super.init(frame: .zero)
        clipsToBounds = true
        renderView.isUserInteractionEnabled = false
        touchView.owner = self
        addSubview(renderView)
        addSubview(touchView)
        textInput.install(in: self)
        textInput.navigateField = { [weak self] key in self?.sendHardwareKey(key) ?? false }
        keyboardLayoutGuide.followsUndockedKeyboard = true
        keyboardLayoutGuide.usesBottomSafeArea = false
        registerForTraitChanges([UITraitPreferredContentSizeCategory.self]) { (content: PolarisMetalContent, _) in
            content.invalidateGeometry()
        }
        NotificationCenter.default.addObserver(self, selector: #selector(updateMotionPreference(_:)),
            name: UIAccessibility.reduceMotionStatusDidChangeNotification, object: nil)
        NotificationCenter.default.addObserver(self, selector: #selector(transparencyChanged(_:)),
            name: UIAccessibility.reduceTransparencyStatusDidChangeNotification, object: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    func connect() -> Bool {
        guard attachment == 0 else { return true }
        let view = UInt(bitPattern: Unmanaged.passRetained(renderView).toOpaque())
        attachment = polaris_ios_surface_create(view, releaseRenderView, queueOnUIKit, copyToUIKitPasteboard)
        return attachment != 0
    }

    func disconnect() {
        setActive(false)
        retire()
        guard attachment != 0 else { return }
        polaris_ios_surface_destroy(attachment)
        attachment = 0
    }

    func waitForNextFrame() {
        presented = false
        // A layout transaction may have submitted a frame for the previous privacy state.
        mountedFrameOutcome = nil
    }

    func retryAfterFailure() {
        needsRecovery = false
        reconcileGeometry()
    }

    func invalidateGeometry() { setNeedsLayout() }

    func systemPostureDidChange() {
        postureLayout = .awaitingScene
        touchView.cancelOnSurface()
    }

    func sceneDidLayout() {
        if postureLayout == .awaitingScene { postureLayout = .awaitingContent }
        invalidateGeometry()
    }

    func finishComposition() { textInput.finishComposition() }

    func takePressOrigin() -> CGPoint? {
        defer { pressOrigin = nil }
        return pressOrigin
    }

    func forwardHardwareKey(_ key: UIKey) -> Bool {
        guard !textInput.isEditing else { return false }
        return sendHardwareKey(key)
    }

    override var accessibilityElements: [Any]? {
        get { collectAccessibility().map { textInput.accessibilityTarget($0) } }
        set {}
    }

    override func accessibilityPerformEscape() -> Bool {
        guard canUseContent, !textInput.isEditing else { return false }
        return polaris_ios_surface_hardware_key(attachment, epoch, 8)
    }

    private var canUseContent: Bool {
        postureLayout == .current && windowFocused && presented && geometry != nil
            && contentAdmission?() == true
    }

    private func collectAccessibility() -> [PolarisAccessibleElement] {
        guard canUseContent else {
            invalidateAccessibility()
            return []
        }
        let snapshot = PolarisAccessibilitySnapshot()
        let pointer = UInt(bitPattern: Unmanaged.passUnretained(snapshot).toOpaque())
        polaris_ios_surface_accessible_elements(attachment, epoch, pointer, PolarisAccessibilitySnapshot.receive)
        var current: [UInt64: PolarisAccessibleElement] = [:]
        let ordered = snapshot.records.map { record in
            let item = accessibleItems[record.id] ?? PolarisAccessibleElement(accessibilityContainer: self)
            item.owner = self
            item.id = record.id
            item.epoch = epoch
            item.flags = record.flags
            item.isInput = PolarisAccessibilityRole(rawValue: record.role) == .input
            item.isAccessibilityElement = true
            item.accessibilityLabel = record.label
            item.accessibilityValue = record.value.isEmpty ? nil : record.value
            item.accessibilityFrameInContainerSpace = renderView.convert(record.frame, to: self)
            let role: UIAccessibilityTraits
            switch PolarisAccessibilityRole(rawValue: record.role) ?? .text {
            case .button, .choice, .input: role = .button
            case .image: role = .image
            case .adjustable where record.flags & (PolarisAccessibleElement.Flag.increment | PolarisAccessibleElement.Flag.decrement) != 0:
                role = .adjustable
            default: role = .staticText
            }
            item.accessibilityTraits = role
            if record.flags & PolarisAccessibleElement.Flag.enabled == 0 {
                item.accessibilityTraits.insert(.notEnabled)
            }
            if record.flags & PolarisAccessibleElement.Flag.selected != 0 {
                item.accessibilityTraits.insert(.selected)
            }
            current[record.id] = item
            return item
        }
        for (id, item) in accessibleItems where current[id] == nil { item.invalidate() }
        accessibleItems = current
        return ordered
    }

    private func invalidateAccessibility() {
        announceFocusAfterInputSync = false
        for item in accessibleItems.values { item.invalidate() }
        accessibleItems.removeAll()
    }

    fileprivate func performAccessibility(id: UInt64, epoch: UInt64, action: UInt8) -> Bool {
        guard self.epoch == epoch, canUseContent, accessibleItems[id] != nil else { return false }
        return polaris_ios_surface_accessible_action(attachment, epoch, id, action)
    }

    private func sendHardwareKey(_ key: UIKey) -> Bool {
        guard canUseContent,
              key.modifierFlags.intersection([.alternate, .command, .control]).isEmpty else { return false }
        let shifted = key.modifierFlags.contains(.shift)
        guard !shifted || key.keyCode == .keyboardTab else { return false }
        let code: UInt8
        switch key.keyCode {
        case .keyboardTab: code = shifted ? 1 : 0
        case .keyboardLeftArrow: code = 2
        case .keyboardRightArrow: code = 3
        case .keyboardUpArrow: code = 4
        case .keyboardDownArrow: code = 5
        case .keyboardReturnOrEnter, .keypadEnter: code = 6
        case .keyboardSpacebar: code = 7
        case .keyboardEscape: code = 8
        default: return false
        }
        let handled = polaris_ios_surface_hardware_key(attachment, epoch, code)
        if handled && code <= 5 && UIAccessibility.isVoiceOverRunning { announceFocusAfterInputSync = true }
        return handled
    }

    var readingPane: CGRect? { geometry?.body }

    var detailBackEpoch: UInt64? {
        canUseContent && !textInput.isEditing && keyboardOcclusion.isEmpty ? epoch : nil
    }

    func detailBackStartEpoch(at location: CGPoint) -> UInt64? {
        updateKeyboardOcclusion()
        let point = touchView.convert(location, from: self)
        guard let geometry, geometry.body.contains(point), !isBlocked(point) else { return nil }
        let leading = geometry.leftToRight ? point.x - geometry.body.minX : geometry.body.maxX - point.x
        return leading <= 24 ? detailBackEpoch : nil
    }

    func setActive(_ active: Bool) {
        self.active = active
        updateWindowFocus()
        if active {
            updateMotionPreference()
            reconcileGeometry()
        }
        // Inactive scenes must stop submitting frames. Keep a drawable of the
        // same viewport available for the return transition.
        clock?.isPaused = !active
    }

    @objc private func updateMotionPreference(_ notification: Notification? = nil) {
        guard active, attachment != 0 else { return }
        let reduced = UIAccessibility.isReduceMotionEnabled
        if reduced { onReduceMotion?() }
        polaris_ios_surface_set_reduced_motion(attachment, reduced)
    }

    @objc private func transparencyChanged(_ notification: Notification) {
        invalidateGeometry()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        // The child may already be queued for layout when the posture changes.
        // Wait for the scene to update its content guide first.
        guard postureLayout != .awaitingScene else { return }
        reconcileGeometry()
        if postureLayout == .awaitingContent { postureLayout = .current }
    }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        updateWindowFocus()
        guard window != nil else { retire(); return }
        onWindowAttached?()
        reconcileGeometry()
    }

    private func sampleGeometry() -> Geometry? {
        guard attachment != 0, let window,
              let viewport = AttachedViewportInputs.capture(in: self, expecting: window), let scene = viewport.scene,
              !viewport.bounds.isEmpty else { return nil }

        // Draw through the vertical insets, but lay out controls and resolve
        // folds in the unobscured portion of the actual, keyboard-sized view.
        let frame = viewport.bounds
        let safeFrame = convert(window.safeAreaLayoutGuide.layoutFrame, from: window)
        let safeBottom = max(0, frame.maxY - safeFrame.maxY)
        let dock = compactDock && pageContent != nil && (appRailSide != 0 || frame.maxY >= safeFrame.maxY)
        var content = pageContent.map { frame.intersection(convert($0, from: superview)) } ?? frame
        // The compact capsule and its companion share one edge. Include the
        // lower part in hit testing, without moving a keyboard or sheet inset.
        if dock && appRailSide == 0 && content.maxY >= safeFrame.maxY {
            content.size.height = frame.maxY - max(8, safeBottom - 12) - content.minY
        }
        guard !content.isEmpty else { return nil }
        let leftToRight = effectiveUserInterfaceLayoutDirection != .rightToLeft
        var railSide = dock ? appRailSide : 0
        if #available(iOS 27.1, *), !compactDock {
            let edge = traitCollection.verticalBarEdge
            if edge == .leading || edge == .trailing {
                railSide = (edge == .leading) == leftToRight ? -1 : 1
            }
        }
        let regions = ActiveReservedViewportRegion.capture(in: self).filter { !$0.frame.intersection(frame).isNull }
        let divisions = regions.filter { $0.kind == .division }
        let horizontalFold = DuoSheetPlacement.horizontalFold(in: divisions.map(\.frame)[...])
        let layout = ViewportGeometry.contentPanes(in: content, avoiding: regions, leftToRight: leftToRight)
        guard let body = layout.reading else { return nil }
        let tabletopHome = horizontalFold.flatMap {
            ViewportGeometry.upperTabletopPane(in: content, above: $0, avoiding: regions, leftToRight: leftToRight)
        } ?? .zero
        let bookPanes = layout.verticalDivision && horizontalFold == nil && layout.panes.count == 2 ? layout.panes : []
        var networkCard = CGRect.zero
        if #available(iOS 27.1, *), !divisions.isEmpty {
            switch DuoSheetPlacement.resolve(divisions: divisions.map(\.frame)[...], bookAnchor: {
                let edge = traitCollection.verticalBarEdge
                if edge == .leading { return .besideBar(leading: true) }
                if edge == .trailing { return .besideBar(leading: false) }
                return nil
            }) {
            case .leading: networkCard = bookPanes.first ?? .zero
            case .trailing: networkCard = bookPanes.last ?? .zero
            case .automatic:
                if let fold = horizontalFold {
                    let below = CGRect(x: content.minX, y: fold.maxY, width: content.width,
                                       height: max(0, content.maxY - fold.maxY))
                    if !regions.contains(where: { !$0.frame.intersection(below).isEmpty }) { networkCard = below }
                } else if !bookPanes.isEmpty {
                    networkCard = body
                }
            case .center: break
            }
            if networkCard.width < 245 || networkCard.height < 3 * 48 { networkCard = .zero }
        }
        let innerPortrait = traitCollection.userInterfaceIdiom == .phone &&
            traitCollection.verticalSizeClass == .regular && railSide == 0 && divisions.isEmpty &&
            window.bounds.width <= window.bounds.height && window.bounds.size == scene.screen.bounds.size &&
            (traitCollection.horizontalSizeClass == .regular || safeFrame.width >= 600)
        return Geometry(window: ObjectIdentifier(window), frame: frame, content: content,
                        safeBottom: safeBottom, compactDock: dock, innerPortrait: innerPortrait,
                        railSide: railSide,
                        blur: !UIAccessibility.isReduceTransparencyEnabled, body: body,
                        tabletopHome: tabletopHome, book: bookPanes,
                        networkCard: networkCard,
                        blocked: regions.map(\.frame), leftToRight: leftToRight, scale: scene.screen.scale,
                        textScale: UIFontMetrics(forTextStyle: .body).scaledValue(for: 17, compatibleWith: traitCollection) / 17,
                        folded: !divisions.isEmpty, tabletop: horizontalFold != nil)
    }

    private func reconcileGeometry() {
        guard active, !needsRecovery, window?.windowScene?.activationState == .foregroundActive else { return }
        let wanted = sampleGeometry()
        guard wanted != geometry else { return }
        let previousGeometry = geometry
        let previousFrame = geometryWindowFrame
        let wasPresented = presented
        guard let wanted, let window else { retire(); return }
        let sameLayer = previousGeometry?.window == wanted.window && previousGeometry?.scale == wanted.scale
        if sameLayer {
            // The view still owns the same Metal layer. Only the hit map and frame are stale.
            resetFrame()
        } else {
            retire()
        }
        let nextFrame = convert(wanted.frame, to: window)
        let shiftsTop = wasPresented && sameLayer && previousFrame.minX == nextFrame.minX &&
            previousFrame.maxX == nextFrame.maxX && previousFrame.maxY == nextFrame.maxY &&
            previousFrame.minY != nextFrame.minY
        // Keep the old drawable at its old position until the replacement uses the new origin.
        let transaction = shiftsTop ? beginPresentation() : nil
        defer { transaction?() }
        renderView.frame = wanted.frame
        // WGPU takes the Metal layer's contents scale from this view's backing layer.
        renderView.contentScaleFactor = wanted.scale
        touchView.frame = wanted.frame
        epoch &+= 1
        let size = wanted.frame.size
        func logical(_ rect: CGRect) -> PolarisSlintRect {
            PolarisSlintRect(x: Float(rect.minX - wanted.frame.minX), y: Float(rect.minY - wanted.frame.minY),
                             width: Float(rect.width), height: Float(rect.height))
        }
        // A side bar can move the status items off the page entirely. Its
        // top edge still fades even when there is no safe-area inset.
        let topInset = Float(wanted.content.minY - wanted.frame.minY)
        let topFade: Float
        if !wanted.tabletopHome.isEmpty {
            // Home starts below the status items. Its scrolling clip can
            // extend to the window edge while the lower pane keeps its guide.
            let safeTop = Float(wanted.tabletopHome.minY - wanted.frame.minY)
            topFade = safeTop > 0 ? min(24 + max(safeTop, 16),
                                       Float(wanted.tabletopHome.maxY - wanted.frame.minY)) : 0
        } else if wanted.railSide != 0 {
            topFade = 36 + 1.5 * topInset
        } else if wanted.compactDock && topInset > 0 {
            topFade = 24 + max(topInset, 16)
        } else {
            topFade = 0
        }
        let viewport = PolarisSlintViewport(width: Float(size.width), height: Float(size.height),
            scale: Float(wanted.scale), text_scale: Float(wanted.textScale), body: logical(wanted.body),
            tabletop_home: logical(wanted.tabletopHome),
            book_first: logical(wanted.book.first ?? .zero), book_second: logical(wanted.book.last ?? .zero),
            network_card: logical(wanted.networkCard),
            top_fade_height: topFade,
            scroll_bottom: Float(wanted.frame.maxY - wanted.content.maxY),
            safe_bottom: Float(wanted.safeBottom), rail_side: wanted.railSide,
            compact_dock: wanted.compactDock, inner_portrait: wanted.innerPortrait, blur: wanted.blur,
            folded: wanted.folded, tabletop: wanted.tabletop, left_to_right: wanted.leftToRight)
        guard polaris_ios_surface_mount(attachment, epoch, viewport) else {
            NSLog("Polaris could not attach the Metal content surface")
            failSurface()
            return
        }
        geometry = wanted
        geometryWindowFrame = nextFrame
        if transaction != nil {
            updateKeyboardOcclusion()
            // Let the usual display-link tick handle readiness and UIKit callbacks.
            // A top-inset change can draw before the display link sees the sheet request.
            let pageBehindEditor = tracksSheetPresses && pageContent != nil &&
                polaris_ios_surface_selected_page(attachment) != 0 &&
                polaris_ios_surface_node_sheet_height(attachment) != 0
            mountedFrameOutcome = polaris_ios_surface_frame(attachment, epoch, pageBehindEditor)
        }
        guard clock == nil else { return }
        let target = Clock()
        target.content = self
        let link = CADisplayLink(target: target, selector: #selector(Clock.tick(_:)))
        link.add(to: .main, forMode: .common)
        clock = link
    }

    private func resetFrame() {
        mountedFrameOutcome = nil
        touchView.cancel()
        presented = false
    }

    private func retire() {
        clock?.invalidate()
        clock = nil
        resetFrame()
        if geometry != nil { polaris_ios_surface_retire(attachment, epoch) }
        geometry = nil
    }

    private func failSurface() {
        needsRecovery = true
        retire()
        onFailure?()
    }

    // Keep the drawable and UIKit changes in one commit when revealing a new
    // surface or moving its origin. Ordinary frames use async presentation.
    private func beginPresentation() -> (() -> Void)? {
        guard let layer = renderView.layer as? CAMetalLayer else { return nil }
        let previous = layer.presentsWithTransaction
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        layer.presentsWithTransaction = true
        return {
            CATransaction.commit()
            layer.presentsWithTransaction = previous
        }
    }

    private func paint() {
        guard active, postureLayout == .current, window?.windowScene?.activationState == .foregroundActive,
              shouldDrawContent?() != false else { return }
        guard let geometry, let window, geometry.window == ObjectIdentifier(window) else {
            retire()
            return
        }
        guard window.windowScene?.activationState == .foregroundActive else { return }
        updateKeyboardOcclusion()
        // A pre-rendered mount cannot acknowledge a newly requested page background.
        let backdrop = needsNodeBackdrop && mountedFrameOutcome == nil
        let transaction = (!presented || backdrop) && mountedFrameOutcome == nil ? beginPresentation() : nil
        defer { transaction?() }
        let outcome = mountedFrameOutcome ?? polaris_ios_surface_frame(attachment, epoch, backdrop)
        mountedFrameOutcome = nil
        switch outcome {
        case 1:
            if backdrop { needsNodeBackdrop = false }
            if !presented {
                presented = true
                onFirstFrame?()
            }
            onFrame?()
        case 0, 5:
            failSurface()
        default:
            break
        }
        if canUseContent {
            textInput.poll(attachment: attachment)
            if announceFocusAfterInputSync {
                announceFocusAfterInputSync = false
                if let focused = collectAccessibility().first(where: { $0.flags & PolarisAccessibleElement.Flag.focused != 0 }) {
                    UIAccessibility.post(notification: .layoutChanged, argument: textInput.accessibilityTarget(focused))
                }
            }
        }
    }

    private func updateWindowFocus() {
        let focused = attachment != 0 && active && canReceiveInput
            && window?.windowScene?.activationState == .foregroundActive
        guard focused != windowFocused else { return }
        windowFocused = focused
        if !focused {
            touchView.cancel()
            invalidateAccessibility()
            textInput.invalidate()
        }
        polaris_ios_surface_focus(attachment, focused)
    }

    private func updateKeyboardOcclusion() {
        // Its docked part has already resized the page via the parent guide.
        // Only a keyboard frame overlapping this view reaches Slint.
        let overlap = touchView.frame.intersection(keyboardLayoutGuide.layoutFrame)
        let rect = overlap.isEmpty ? .zero : touchView.convert(overlap, from: self)
        guard rect != keyboardOcclusion else { return }
        keyboardOcclusion = rect
        polaris_ios_surface_keyboard(attachment, PolarisSlintRect(
            x: Float(rect.minX), y: Float(rect.minY), width: Float(rect.width), height: Float(rect.height)))
        touchView.cancel(under: rect)
    }

    private func beginTouch(at point: CGPoint, timestamp: TimeInterval) -> Bool {
        updateKeyboardOcclusion()
        guard canUseContent, !isBlocked(point) else { return false }
        textInput.finishComposition()
        return sendTouch(0, point, timestamp: timestamp)
    }

    private func isBlocked(_ point: CGPoint) -> Bool {
        guard let geometry else { return true }
        var content = geometry.content
        // A Slint sheet draws over the hidden tab bar without changing UIKit's page guide.
        if sheetCoversTabBar && geometry.railSide == 0 {
            content.size.height = geometry.frame.maxY - geometry.safeBottom - content.minY
        }
        return !content.contains(point) || keyboardOcclusion.contains(point)
            || geometry.blocked.contains { $0.contains(point) }
    }

    private func sendTouch(_ phase: UInt8, _ point: CGPoint, timestamp: TimeInterval? = nil) -> Bool {
        guard windowFocused, presented, let geometry, let window, geometry.window == ObjectIdentifier(window),
              window.windowScene?.activationState == .foregroundActive else { return false }
        if phase != 3 && (contentAdmission?() != true || isBlocked(point)) {
            if phase != 0 { _ = polaris_ios_surface_touch(attachment, epoch, 3, Float(point.x), Float(point.y), 0) }
            return false
        }
        // UIKit and Slint have different clock origins. Pass only the delay since sampling.
        let age = timestamp.map { max(0, CACurrentMediaTime() - $0) } ?? 0
        let handled = polaris_ios_surface_touch(attachment, epoch, phase, Float(point.x), Float(point.y), age)
        if tracksSheetPresses, phase == 2, handled { pressOrigin = touchView.convert(point, to: window) }
        return handled
    }
}
