import AppKit
import Metal
import QuartzCore
import ODLocalization
#if canImport(ODShared)
import ODShared
#endif

// AppKit window of the S10-07 display viewer: an NSView backed by a CAMetalLayer. Every ready frame is
// shown through MetalPresenter; "no signal", "mode change", "disconnected" and "incompatible" are shown
// as a distinct colour and a text label, never as a frozen last frame (FRAME_TRANSPORT_V1.md 7.2).
// S10-11: the drawable is always the view's physical size (bounds x backingScaleFactor); the frame is drawn into a
// viewport inside it (aspect-preserving letterbox, or 1 guest pixel = 1 physical pixel with `pixelExact`), the margins
// are the plain background colour. A resize or a change of scale factor only redraws with a new drawable size and
// viewport: the shown texture is neither recreated nor dropped. Call everything on the main thread.
// S10-16: with an `InputChannelUI` the window also collects mouse, wheel and keyboard events (INPUT_TRANSPORT_V1.md sections 5 and 6),
// translates them (point -> physical pixel -> guest pixel through ViewportLayout, kVK_* -> HID usage) and hands them to the
// channel; focus changes become FOCUS GAINED/LOST. Without a channel nothing is collected and the window behaves as before.
// S11-10: the window is also used by the application (target ODDisplay; what the application and the viewer use is `package`).
// Hooks that the viewer does not set and that change nothing for it: `setOverlay` (text and colour instead of the frame, for
// paused or stopped machines), `mode` (changeable), `setInputCaptured` (input is collected only while captured; the default is
// captured, as before), `hidesHostCursor`, `inputTextFormatter`, `onInputChange` and `keyChordHandler` (the release chord).

final class DisplayView: NSView {
    private let metalLayer = CAMetalLayer()
    var fileDrop: (([URL], Bool) -> Bool)?
    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard sender.draggingSourceOperationMask.contains(.copy),
              let urls = sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: NSNumber(value: true)]) as? [URL],
              fileDrop?(urls, false) == true else { return [] }
        return .copy
    }
    override func prepareForDragOperation(_ sender: NSDraggingInfo) -> Bool { !draggingEntered(sender).isEmpty }
    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        guard sender.draggingSourceOperationMask.contains(.copy),
              let urls = sender.draggingPasteboard.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: NSNumber(value: true)]) as? [URL] else { return false }
        return fileDrop?(urls, true) == true
    }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    override func makeBackingLayer() -> CALayer { metalLayer }

    var layerForPresentation: CAMetalLayer { metalLayer }

    /// Called on every layout pass (window resize, live resize) and when the backing scale factor changes.
    var onGeometryChange: (() -> Void)?

    /// S10-16: every mouse, drag and wheel event of the view content (the title bar and the window frame are not forwarded).
    var onMouseEvent: ((NSEvent) -> Void)?

    /// S11-10: while true the host cursor is invisible over the view (a transparent cursor rect), nowhere else.
    var hidesCursor = false {
        didSet {
            guard hidesCursor != oldValue else { return }
            window?.invalidateCursorRects(for: self)
        }
    }

    private static let blankCursor = NSCursor(image: NSImage(size: NSSize(width: 1, height: 1)), hotSpot: .zero)

    override func resetCursorRects() {
        super.resetCursorRects()
        if hidesCursor { addCursorRect(bounds, cursor: DisplayView.blankCursor) }
    }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(NSTrackingArea(
            rect: .zero, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect], owner: self, userInfo: nil))
    }

    override func mouseMoved(with event: NSEvent) { onMouseEvent?(event) }
    override func mouseDown(with event: NSEvent) { onMouseEvent?(event) }
    override func mouseUp(with event: NSEvent) { onMouseEvent?(event) }
    override func mouseDragged(with event: NSEvent) { onMouseEvent?(event) }
    override func rightMouseDown(with event: NSEvent) { onMouseEvent?(event) }
    override func rightMouseUp(with event: NSEvent) { onMouseEvent?(event) }
    override func rightMouseDragged(with event: NSEvent) { onMouseEvent?(event) }
    override func otherMouseDown(with event: NSEvent) { onMouseEvent?(event) }
    override func otherMouseUp(with event: NSEvent) { onMouseEvent?(event) }
    override func otherMouseDragged(with event: NSEvent) { onMouseEvent?(event) }
    override func scrollWheel(with event: NSEvent) { onMouseEvent?(event) }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        metalLayer.contentsScale = window?.backingScaleFactor ?? 1
        onGeometryChange?()
    }

    override func layout() {
        super.layout()
        onGeometryChange?()
    }
}

/// S11-10: text over the window instead of the frame (the window draws a colour and the text, never the shown texture).
package struct DisplayOverlay: Equatable {
    package var text: String
    package var red: Double
    package var green: Double
    package var blue: Double

    package init(text: String, red: Double, green: Double, blue: Double) {
        self.text = text
        self.red = red
        self.green = green
        self.blue = blue
    }
}

/// S11-10: what the input channel is doing, without the channel type itself.
package enum InputPhase: Equatable {
    case connecting
    case ready(guestDelivery: Bool)
    case closed(String)
    case incompatible(UInt16)
}

/// The usages of the menu item "Отправить Ctrl+Alt+Del" (HID keyboard page: Left Control, Left Alt, Delete).
package enum CtrlAltDelete {
    package static let usages: [UInt16] = [0xE0, 0xE2, 0x4C]
}

/// Pixel Perfect remains available when the guest frame fits in the physical drawable. If it
/// would crop the frame, use fit for that draw so the full guest display remains visible.
package enum DisplayPresentation {
    package static func safeMode(
        requested: PresentMode, frameWidth: Int?, frameHeight: Int?, targetWidth: Int, targetHeight: Int
    ) -> PresentMode {
        guard requested == .pixelExact, let frameWidth, let frameHeight,
              frameWidth > targetWidth || frameHeight > targetHeight else { return requested }
        return .fit
    }
}

package final class DisplayWindow: NSObject {
    package let window: NSWindow
    private let view: DisplayView
    private let label: NSTextField
    private let presenter: MetalPresenter
    /// Home's non-interactive preview shares the accepted texture and presenter. The callback is installed
    /// only while a preview view is attached; it must render only when that view is visible.
    private var previewRefreshers: [UUID: () -> Void] = [:]
    /// The application opts into avoiding drawables for hidden tab windows. The standalone viewer
    /// keeps its existing presentation cadence.
    package var avoidsHiddenRendering = false
    private let localize: (String, String) -> String
    private var transferPanel: NSStackView?
    private var transferLabel: NSTextField?
    private var transferCancel: NSButton?
    package var onFileDrop: (([URL], Bool) -> Bool)? {
        didSet {
            view.fileDrop = onFileDrop
            if onFileDrop == nil { view.unregisterDraggedTypes() }
            else { view.registerForDraggedTypes([.fileURL]) }
        }
    }
    package var onCancelFileTransfer: (() -> Void)?
    package func showFileTransfer(_ text: String, canCancel: Bool) {
        if transferPanel == nil {
            let label = NSTextField(wrappingLabelWithString: text)
            label.textColor = .labelColor
            let button = NSButton(title: localize("display.cancel-transfer", "Cancel"), target: nil, action: nil)
            button.target = self
            button.action = #selector(cancelFileTransferAction)
            let stack = NSStackView(views: [label, button])
            stack.orientation = .horizontal
            stack.spacing = 8
            stack.edgeInsets = NSEdgeInsets(top: 8, left: 10, bottom: 8, right: 10)
            stack.wantsLayer = true
            stack.layer?.backgroundColor = NSColor.windowBackgroundColor.withAlphaComponent(0.94).cgColor
            stack.layer?.cornerRadius = 6
            stack.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(stack)
            NSLayoutConstraint.activate([
                stack.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
                stack.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -12),
                stack.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -12),
            ])
            transferPanel = stack; transferLabel = label; transferCancel = button
        }
        transferLabel?.stringValue = text
        transferCancel?.isHidden = !canCancel
    }
    @objc private func cancelFileTransferAction() { onCancelFileTransfer?() }
    /// How the frame is drawn (S10-11); the application changes it from the menu "Вид".
    package var mode: PresentMode {
        didSet { if mode != oldValue { redraw() } }
    }
    private var overlay: DisplayOverlay?
    /// Input events are collected only while captured (S11-10). The viewer never changes the default.
    private var inputCaptured = true
    /// Release chord of the captured mode: called for a key down (not a repeat) before the translation; true consumes the key.
    package var keyChordHandler: ((_ keyCode: UInt16, _ flags: NSEvent.ModifierFlags) -> Bool)?
    /// Profile 128: a click on the picture of a machine that is not captured captures the input (true: the click is taken and not sent).
    package var clickCaptureHandler: (() -> Bool)?
    /// Replaces the subtitle text built from the channel state (the application writes it in Russian).
    package var inputTextFormatter: ((InputPhase) -> String)? {
        didSet { updateInputText() }
    }
    /// Called after every change of the channel state, on the main thread.
    package var onInputChange: (() -> Void)?
    private var lastState: FrameReaderState = .connecting
    private var lastDetail: String?
    private let input: InputChannelUI?
    /// The frame that is shown, as published with the last reader state (S10-16, section 5.3 step 6).
    private var shownInfo: ShownFrame?
    private var benchmarkGeneration: UInt64?
    private var keyMonitor: Any?
    private var focusObservers: [NSObjectProtocol] = []

    package init(
        presenter: MetalPresenter, title: String, contentSize: NSSize, mode: PresentMode, input: InputChannelUI? = nil,
        readableDrawable: Bool = false,
        localize: @escaping (String, String) -> String = { _, english in english }
    ) {
        self.presenter = presenter
        self.mode = mode
        self.input = input
        self.localize = localize
        view = DisplayView(frame: NSRect(origin: .zero, size: contentSize))
        let layer = view.layerForPresentation
        layer.device = presenter.device
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = !readableDrawable
        layer.isOpaque = true
        layer.magnificationFilter = .nearest
        layer.minificationFilter = .nearest

        label = NSTextField(labelWithString: localize("display.no-signal", "No signal"))
        label.textColor = .white
        label.font = .systemFont(ofSize: 22, weight: .medium)
        label.alignment = .center
        label.maximumNumberOfLines = 0
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: view.leadingAnchor, constant: 12),
            label.trailingAnchor.constraint(lessThanOrEqualTo: view.trailingAnchor, constant: -12),
        ])

        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: readableDrawable ? [.titled, .closable, .miniaturizable] : [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        super.init()
        window.title = title
        window.contentView = view
        window.isReleasedWhenClosed = false
        window.center()
        NotificationCenter.default.addObserver(self, selector: #selector(windowVisibilityChanged),
                                               name: NSWindow.didChangeOcclusionStateNotification, object: window)
        NotificationCenter.default.addObserver(self, selector: #selector(windowVisibilityChanged),
                                               name: NSWindow.didBecomeKeyNotification, object: window)
        refresh(state: .connecting, detail: nil)
        if !readableDrawable {
            view.onGeometryChange = { [weak self] in self?.redraw() }
        }
        setUpInput()
    }

    deinit { tearDownInput() }

    @objc private func windowVisibilityChanged() {
        guard avoidsHiddenRendering, window.isVisible && !window.isMiniaturized && window.occlusionState.contains(.visible) else { return }
        redraw()
    }

    package func registerPreviewRefresh(_ callback: @escaping () -> Void) -> UUID {
        let token = UUID()
        previewRefreshers[token] = callback
        return token
    }

    package func unregisterPreviewRefresh(_ token: UUID) {
        previewRefreshers[token] = nil
    }

    /// State of the input channel for reports (nil without `--input-channel`).
    package var inputStatusText: String? { input?.statusText }

    /// State of the input channel; nil without a channel.
    package var inputPhase: InputPhase? {
        guard let input else { return nil }
        switch input.state {
        case .handshake: return .connecting
        case .ready: return .ready(guestDelivery: input.guestDelivery == true)
        case let .closed(reason): return .closed(reason)
        case let .incompatible(version): return .incompatible(version)
        }
    }

    package var isInputCaptured: Bool { inputCaptured }

    /// Starts or stops the collection of input events. On release the guest gets FOCUS LOST (pressed keys are released, 6.4);
    /// on capture FOCUS GAINED, when the window is key.
    package func setInputCaptured(_ captured: Bool) {
        guard captured != inputCaptured else { return }
        inputCaptured = captured
        input?.windowFocus(gained: captured && window.isKeyWindow)
    }

    package var hidesHostCursor: Bool {
        get { view.hidesCursor }
        set { view.hidesCursor = newValue }
    }

    /// Logical size (view bounds, points) and physical size (drawable, pixels) for reports.
    package var geometryDescription: String {
        let scale = window.backingScaleFactor
        let drawable = view.layerForPresentation.drawableSize
        return "logical=\(Int(view.bounds.width))x\(Int(view.bounds.height)) "
            + "physical=\(Int(drawable.width))x\(Int(drawable.height)) scale=\(scale)"
    }

    package var benchmarkGeometry: (logicalWidth: Int, logicalHeight: Int, physicalWidth: Int, physicalHeight: Int, scale: Double) {
        let scale = window.backingScaleFactor
        let drawable = view.layerForPresentation.drawableSize
        return (Int(view.bounds.width), Int(view.bounds.height), Int(drawable.width), Int(drawable.height), Double(scale))
    }

    /// Redraws the current state after a resize or scale change; the last frame stays in the presenter.
    private func redraw() {
        refresh(state: lastState, detail: lastDetail)
    }

    /// S11-12: the configuration of the displays changed (`NSApplication.didChangeScreenParametersNotification`). A window that did not move may
    /// still have a new backing scale; the drawable and the viewport are rebuilt by the same `redraw()` as for a resize (S10-11). The shown
    /// texture is kept. The guest's screens are not touched.
    package func screenParametersChanged() {
        view.layerForPresentation.contentsScale = window.backingScaleFactor
        redraw()
    }

    package func show() {
        window.acceptsMouseMovedEvents = true
        window.makeKeyAndOrderFront(nil)
        window.makeFirstResponder(view)
    }

#if OD_GRAPHICS_LAB
    /// Makes the one-shot graphics frame visible without scheduling a second drawable render.
    package func markGraphicsFrameReady() {
        lastState = .showing
        lastDetail = nil
        label.isHidden = true
    }

    /// Presents one fixed 800×600 drawable and reads back its own texture.
    package func presentGraphicsDrawable(
        completion: @escaping (_ pixels: [UInt8]?, _ presentedTime: Double?) -> Void
    ) -> Bool {
        let layer = view.layerForPresentation
        fputs("OD_GRAPHICS_DRAWABLE_DEBUG before_next_drawable visible=\(window.isVisible) occlusion_visible=\(window.occlusionState.contains(.visible)) miniaturized=\(window.isMiniaturized) active_space=\(window.isOnActiveSpace) app_active=\(NSApp.isActive) drawable=\(layer.drawableSize.width)x\(layer.drawableSize.height)\n", stderr)
        guard layer.drawableSize.width == 800, layer.drawableSize.height == 600,
              let drawable = layer.nextDrawable(), drawable.texture.width == 800,
              drawable.texture.height == 600 else {
            completion(nil, nil)
            return false
        }
        presenter.renderDrawableReadback(to: drawable, completion: completion)
        return true
    }
#endif

    /// Reader state together with the frame that is shown (nil when no frame is current). `shown` feeds the absolute
    /// position of mouse events (INPUT_TRANSPORT_V1.md 5.3 step 6).
    package func update(state: FrameReaderState, detail: String?, shown: ShownFrame?, benchmarkGeneration: UInt64? = nil) {
        shownInfo = shown
        self.benchmarkGeneration = benchmarkGeneration
        refresh(state: state, detail: detail)
    }

    /// Redraws for the reader state. `showing` draws the shown texture; every other state draws a colour and text.
    package func setOverlay(_ overlay: DisplayOverlay?) {
        guard overlay != self.overlay else { return }
        self.overlay = overlay
        redraw()
    }

    package func refresh(state: FrameReaderState, detail: String?) {
        lastState = state
        lastDetail = detail
        let layer = view.layerForPresentation
        var background: MTLClearColor
        var text: String?
        switch state {
        case .showing:
            background = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
        case .connecting, .noSignal:
            background = MTLClearColor(red: 0.12, green: 0.12, blue: 0.14, alpha: 1)
            text = localize("display.no-signal", "No signal")
        case .modeChanging:
            background = MTLClearColor(red: 0.08, green: 0.16, blue: 0.40, alpha: 1)
            text = localize("display.changing-mode", "Changing mode")
        case .disabled:
            // Screen 1 disabled by the guest (DISPLAY_DEVICE.md 16.6): no frame, no stale picture.
            background = MTLClearColor(red: 0.10, green: 0.10, blue: 0.10, alpha: 1)
            text = localize("display.disabled", "Display disabled")
        case let .disconnected(reason):
            background = MTLClearColor(red: 0.40, green: 0.08, blue: 0.08, alpha: 1)
            text = String(
                format: localize("display.disconnected", "No signal: VMHost disconnected\n%@"), arguments: [detail ?? reason])
        case let .incompatible(reason):
            background = MTLClearColor(red: 0.45, green: 0.28, blue: 0.04, alpha: 1)
            text = String(
                format: localize("display.incompatible", "Incompatible version\n%@"), arguments: [detail ?? reason])
        }
        var drawFrame = true
        if let overlay {
            // S11-10: the application's own words and colour; the shown texture stays in the presenter but is not drawn.
            background = MTLClearColor(red: overlay.red, green: overlay.green, blue: overlay.blue, alpha: 1)
            text = overlay.text
            drawFrame = false
        }
        label.isHidden = text == nil
        if let text { label.stringValue = text }

        let scale = window.backingScaleFactor
        let size = ViewportLayout.drawableSize(
            logicalWidth: Double(view.bounds.width), logicalHeight: Double(view.bounds.height), scale: Double(scale))
        layer.drawableSize = CGSize(width: size.width, height: size.height)
        if !avoidsHiddenRendering || (window.isVisible && !window.isMiniaturized && window.occlusionState.contains(.visible)),
           let drawable = layer.nextDrawable() {
            let frame = presenter.shownSize
            let safeMode = avoidsHiddenRendering ? DisplayPresentation.safeMode(
                requested: mode, frameWidth: frame?.width, frameHeight: frame?.height,
                targetWidth: Int(size.width), targetHeight: Int(size.height)) : mode
            presenter.render(to: drawable, background: background, mode: safeMode, drawFrame: drawFrame,
                             benchmarkGeneration: benchmarkGeneration)
        }
        previewRefreshers.values.forEach { $0() }
    }

    /// Draws the current accepted image to Home's independent, read-only layer. It deliberately ignores
    /// window overlays and always aspect-fits the guest frame. The presenter retains the source texture;
    /// this path does not read back or copy pixels.
    package func renderPreview(
        to layer: CAMetalLayer, logicalSize: NSSize, backingScale: CGFloat, allowsFrame: Bool = true
    ) -> (width: Int, height: Int)? {
        guard logicalSize.width > 0, logicalSize.height > 0, backingScale > 0 else { return nil }
        if layer.device == nil { layer.device = presenter.device }
        let width = max(1, Int((logicalSize.width * backingScale).rounded()))
        let height = max(1, Int((logicalSize.height * backingScale).rounded()))
        layer.contentsScale = backingScale
        layer.drawableSize = CGSize(width: width, height: height)
        guard let drawable = layer.nextDrawable() else { return presenter.shownSize }
        let showing = allowsFrame && lastState == .showing
        presenter.render(to: drawable, background: MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1),
                         mode: .fit, drawFrame: showing)
        return showing ? presenter.shownSize : nil
    }
}

// MARK: Input (S10-16)

extension DisplayWindow {
    fileprivate func setUpInput() {
        guard let input else { return }
        view.onMouseEvent = { [weak self] event in self?.handleMouse(event) }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) { [weak self] event in
            guard let self else { return event }
            return self.handleKey(event)
        }
        input.onChange = { [weak self] in self?.updateInputText() }
        // Section 6.4: GAINED on windowDidBecomeKey; LOST on resign key, resign active, minimise and close.
        let center = NotificationCenter.default
        let gained: [(Notification.Name, Bool)] = [
            (NSWindow.didBecomeKeyNotification, true), (NSWindow.didResignKeyNotification, false),
            (NSWindow.didMiniaturizeNotification, false), (NSWindow.willCloseNotification, false),
        ]
        for (name, value) in gained {
            focusObservers.append(center.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                self?.input?.windowFocus(gained: value && self?.inputCaptured == true)
            })
        }
        focusObservers.append(center.addObserver(
            forName: NSApplication.didResignActiveNotification, object: nil, queue: .main
        ) { [weak input] _ in input?.windowFocus(gained: false) })
        updateInputText()
    }

    /// Removes the monitor and the observers and closes the channel (VMHost sees EOF).
    package func tearDownInput() {
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        keyMonitor = nil
        focusObservers.forEach { NotificationCenter.default.removeObserver($0) }
        focusObservers = []
        input?.shutdown()
    }

    fileprivate func updateInputText() {
        guard let input else { return }
        if let formatter = inputTextFormatter, let phase = inputPhase {
            window.subtitle = formatter(phase)
        } else {
            window.subtitle = input.statusText
        }
        onInputChange?()
    }

    /// Geometry of the moment (5.3): bounds, scale and shown frame are read again for every event.
    private func currentGeometry() -> InputGeometry {
        var shown: ShownFrame?
        if lastState == .showing, let info = shownInfo, let size = presenter.shownSize,
           size.width == info.width, size.height == info.height {
            shown = info
        }
        let drawable = view.layerForPresentation.drawableSize
        let inputMode = avoidsHiddenRendering ? DisplayPresentation.safeMode(
            requested: mode, frameWidth: presenter.shownSize?.width, frameHeight: presenter.shownSize?.height,
            targetWidth: Int(drawable.width), targetHeight: Int(drawable.height)) : mode
        return InputGeometry(
            boundsWidth: Double(view.bounds.width), boundsHeight: Double(view.bounds.height),
            scale: Double(window.backingScaleFactor), mode: inputMode, shown: shown)
    }

    /// Version-2 absolute pointer geometry uses the current drawable size and the current shown frame, never a cached viewport.
    private func currentPointerMapperV2() -> HostPointerMapperV2? {
        var frame: HostPointerFrameV2?
        if lastState == .showing, let info = shownInfo, let size = presenter.shownSize,
           size.width == info.width, size.height == info.height {
            frame = HostPointerFrameV2(width: info.width, height: info.height, modeEpoch: info.modeChangeCount)
        }
        let drawable = view.layerForPresentation.drawableSize
        guard drawable.width.isFinite, drawable.height.isFinite,
              drawable.width >= 1, drawable.height >= 1,
              drawable.width <= 32_768, drawable.height <= 32_768 else { return nil }
        let inputMode = avoidsHiddenRendering ? DisplayPresentation.safeMode(
            requested: mode, frameWidth: presenter.shownSize?.width, frameHeight: presenter.shownSize?.height,
            targetWidth: Int(drawable.width), targetHeight: Int(drawable.height)) : mode
        return HostPointerMapperV2(
            boundsWidth: Double(view.bounds.width), boundsHeight: Double(view.bounds.height),
            drawableWidth: Int(drawable.width), drawableHeight: Int(drawable.height), mode: inputMode, frame: frame)
    }

    /// Menu "Отправить Ctrl+Alt+Del": the three usages go down in order and up in the reverse order (INPUT_TRANSPORT 6.3: the usual DOWN/UP
    /// rules apply, a usage that is already pressed is not repeated). The host never sees this chord: macOS keeps it.
    package func sendCtrlAltDelete() {
        guard let input, inputCaptured, input.isCollecting else { return }
        for usage in CtrlAltDelete.usages { input.usage(page: InputUsagePage.keyboard, id: usage, down: true) }
        for usage in CtrlAltDelete.usages.reversed() { input.usage(page: InputUsagePage.keyboard, id: usage, down: false) }
    }

    /// Keyboard (6.2, 6.3): the local monitor sees `keyDown`/`keyUp` before menu key equivalents. nil swallows the event.
    fileprivate func handleKey(_ event: NSEvent) -> NSEvent? {
        guard let input, inputCaptured, event.window === window, input.isCollecting else { return event }
        let code = event.keyCode
        if event.type == .keyDown, !event.isARepeat, keyChordHandler?(code, event.modifierFlags) == true { return nil }
        switch event.type {
        case .keyDown, .keyUp:
            let down = event.type == .keyDown
            if down && event.isARepeat {
                input.noteRepeat()
                return nil
            }
            guard let usage = HIDUsage.usage(forKeyCode: code) else {
                input.noteUnmapped(keyCode: code)
                return nil
            }
            input.usage(page: InputUsagePage.keyboard, id: usage, down: down)
        case .flagsChanged:
            if code == HIDUsage.capsLockKeyCode {
                input.capsLockToggle()
            } else if let mask = HIDUsage.deviceModifierMask(forKeyCode: code), let usage = HIDUsage.usage(forKeyCode: code) {
                input.usage(page: InputUsagePage.keyboard, id: usage, down: event.modifierFlags.rawValue & mask != 0)
            } else {
                input.noteUnmapped(keyCode: code)
            }
        default:
            return event
        }
        return nil
    }

    /// Mouse and wheel (5.2 to 5.5).
    fileprivate func handleMouse(_ event: NSEvent) {
        if !inputCaptured, event.type == .leftMouseDown, clickCaptureHandler?() == true { return }
        guard let input, inputCaptured, input.isCollecting else { return }
        let point = view.convert(event.locationInWindow, from: nil)
        if input.usesProtocolV2 {
            let absolute = currentPointerMapperV2()?.absolute(pointX: Double(point.x), pointY: Double(point.y))
            switch event.type {
            case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
                input.motionV2(wheel: 0, pan: 0, absolute: absolute)
            case .leftMouseDown, .rightMouseDown, .otherMouseDown:
                let positioned = absolute.map {
                    InputAbsolute(x: UInt32($0.x), y: UInt32($0.y), width: 32_768, height: 32_768, modeChangeCount: $0.modeEpoch)
                }
                input.button(number: event.buttonNumber, down: true, absolute: positioned)
            case .leftMouseUp, .rightMouseUp, .otherMouseUp:
                input.button(number: event.buttonNumber, down: false, absolute: nil)
            case .scrollWheel:
                let units = input.scrollUnits(
                    deltaX: Double(event.scrollingDeltaX), deltaY: Double(event.scrollingDeltaY),
                    precise: event.hasPreciseScrollingDeltas, invertedFromDevice: event.isDirectionInvertedFromDevice)
                input.motionV2(wheel: units.wheel, pan: units.pan, absolute: absolute)
            default:
                break
            }
            return
        }
        let geometry = currentGeometry()
        let absolute = geometry.absolute(pointX: Double(point.x), pointY: Double(point.y))
        switch event.type {
        case .mouseMoved, .leftMouseDragged, .rightMouseDragged, .otherMouseDragged:
            let delta = input.relativeDelta(dxPoints: Double(event.deltaX), dyPoints: Double(event.deltaY), geometry: geometry)
            input.motion(dx: delta.dx, dy: delta.dy, wheel: 0, pan: 0, absolute: absolute)
        case .leftMouseDown, .rightMouseDown, .otherMouseDown:
            input.button(number: event.buttonNumber, down: true, absolute: absolute)
        case .leftMouseUp, .rightMouseUp, .otherMouseUp:
            input.button(number: event.buttonNumber, down: false, absolute: absolute)
        case .scrollWheel:
            let units = input.scrollUnits(
                deltaX: Double(event.scrollingDeltaX), deltaY: Double(event.scrollingDeltaY),
                precise: event.hasPreciseScrollingDeltas, invertedFromDevice: event.isDirectionInvertedFromDevice)
            input.motion(dx: 0, dy: 0, wheel: units.wheel, pan: units.pan, absolute: absolute)
        default:
            break
        }
    }
}
