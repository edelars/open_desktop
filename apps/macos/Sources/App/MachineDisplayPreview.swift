import AppKit
import Metal
import QuartzCore
import SwiftUI
import ODDisplay
import ODLocalization

/// Read-only Home surface for the one live display owned by a machine's VM window.
/// It asks that window's presenter to draw directly into its own layer; no frame bytes
/// leave Metal and the guest input channel remains attached only to the interactive window.
struct MachineDisplayPreview: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var tabs: MachineTabWorkspace
    @State private var shownSize: (width: Int, height: Int)?

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            PreviewMetalSurface(machine: machine, tabs: tabs) { size in
                guard shownSize?.width != size?.width || shownSize?.height != size?.height else { return }
                shownSize = size
            }
            .background(Color.black)
            if let shownSize {
                Text("\(shownSize.width) × \(shownSize.height)")
                    .font(.system(size: 11, weight: .medium, design: .monospaced))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 5)
                    .background(.black.opacity(0.72), in: RoundedRectangle(cornerRadius: 5))
                    .padding(10)
                    .accessibilityLabel(AppLocalization.format(
                        "tabs.preview-resolution", defaultValue: "%@ by %@ pixels",
                        arguments: [String(shownSize.width), String(shownSize.height)]))
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 12))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(AppLocalization.format(
            "tabs.preview-label", defaultValue: "%@ display preview", arguments: [machine.displayName]))
    }
}

private struct PreviewMetalSurface: NSViewRepresentable {
    let machine: MachineController
    let tabs: MachineTabWorkspace
    let onResolution: ((width: Int, height: Int)?) -> Void

    func makeNSView(context: Context) -> PreviewMetalView {
        let view = PreviewMetalView()
        view.onResolution = onResolution
        view.machine = machine
        view.tabs = tabs
        view.updateRegistration()
        return view
    }

    func updateNSView(_ view: PreviewMetalView, context: Context) {
        view.machine = machine
        view.tabs = tabs
        view.onResolution = onResolution
        view.updateRegistration()
        view.renderPreview()
    }

    static func dismantleNSView(_ view: PreviewMetalView, coordinator: ()) {
        view.detach()
    }
}

private final class PreviewMetalView: NSView {
    private let previewLayer = CAMetalLayer()
    weak var machine: MachineController?
    weak var tabs: MachineTabWorkspace?
    var onResolution: (((width: Int, height: Int)?) -> Void)?
    private weak var registeredDisplay: DisplayWindow?
    private var previewToken: UUID?
    private var windowObservers: [NSObjectProtocol] = []
    private var reportedSize: (width: Int, height: Int)?
    private weak var pendingClearDisplay: DisplayWindow?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        previewLayer.device = MTLCreateSystemDefaultDevice()
        previewLayer.pixelFormat = .bgra8Unorm
        previewLayer.framebufferOnly = true
        previewLayer.contentsScale = 1
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    override func makeBackingLayer() -> CALayer { previewLayer }

    override func layout() {
        super.layout()
        renderPreview()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        windowObservers.forEach(NotificationCenter.default.removeObserver)
        windowObservers.removeAll()
        if let window {
            for name in [NSWindow.didChangeOcclusionStateNotification, NSWindow.didBecomeKeyNotification,
                         NSWindow.didResignKeyNotification, NSWindow.didResizeNotification,
                         NSWindow.didChangeBackingPropertiesNotification] {
                windowObservers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) {
                    [weak self] _ in self?.renderPreview()
                })
            }
        }
        renderPreview()
    }

    func updateRegistration() {
        let next = machine.flatMap { tabs?.windowCenter?.window(for: $0)?.display }
        if registeredDisplay !== next {
            if let old = registeredDisplay, let window,
               window.isVisible && !window.isMiniaturized && window.occlusionState.contains(.visible),
               !isHiddenOrHasHiddenAncestor, !visibleRect.isEmpty {
                _ = old.renderPreview(to: previewLayer, logicalSize: bounds.size,
                                      backingScale: window.backingScaleFactor, allowsFrame: false)
            } else if next == nil {
                pendingClearDisplay = registeredDisplay
            }
            if let previewToken { registeredDisplay?.unregisterPreviewRefresh(previewToken) }
            previewToken = nil
            registeredDisplay = next
            if next != nil { pendingClearDisplay = nil }
            previewToken = next?.registerPreviewRefresh { [weak self] in self?.renderPreview() }
        }
    }

    func detach() {
        if let previewToken { registeredDisplay?.unregisterPreviewRefresh(previewToken) }
        windowObservers.forEach(NotificationCenter.default.removeObserver)
        windowObservers.removeAll()
        previewToken = nil
        registeredDisplay = nil
    }

    func renderPreview() {
        guard let window, window.isVisible, !window.isMiniaturized, window.occlusionState.contains(.visible),
              !isHiddenOrHasHiddenAncestor, !visibleRect.isEmpty else {
            report(nil)
            return
        }
        guard let machine, let display = registeredDisplay else {
            if let pendingClearDisplay {
                _ = pendingClearDisplay.renderPreview(to: previewLayer, logicalSize: bounds.size,
                                                      backingScale: window.backingScaleFactor, allowsFrame: false)
                self.pendingClearDisplay = nil
            }
            report(nil)
            return
        }
        let allowsFrame = MachineWindowModel.previewAllowsFrame(run: machine.runState)
        let size = display.renderPreview(to: previewLayer, logicalSize: bounds.size,
                                         backingScale: window.backingScaleFactor, allowsFrame: allowsFrame)
        report(size)
    }

    private func report(_ size: (width: Int, height: Int)?) {
        guard reportedSize?.width != size?.width || reportedSize?.height != size?.height else { return }
        reportedSize = size
        let callback = onResolution
        DispatchQueue.main.async { callback?(size) }
    }
}
