import AppKit
import Combine
import SwiftUI
import UniformTypeIdentifiers
import ODLocalization

/// Each tab keeps its real AppKit window and its VM display/input lifetime. The workspace owns
/// only the visible window and order in each logical group, leaving AppKit's tab bar disabled.
final class MachineTabWorkspace: ObservableObject {
    static let tabbingIdentifier = "dev.opendesk.machine-tabs"

    weak var windowCenter: MachineWindowCenter?
    weak var library: LibraryModel? {
        didSet {
            libraryObserver = library?.$machines.sink { [weak self] machines in
                self?.reconcileMachines(keeping: Set(machines.map(\.id)))
            }
        }
    }
    private var libraryObserver: AnyCancellable?
    private weak var welcomeWindow: NSWindow?
    private var observers: [NSObjectProtocol] = []
    private var titlebarMouseMonitor: Any?
    private weak var pressedCloseWindow: NSWindow?
    private var reopenWelcome: (() -> Void)?
    private var selectReopenedWelcome = false
    private weak var pendingWelcomeAnchor: NSWindow?
    private var placeholders: [String: MachinePlaceholderWindow] = [:]
    private var tabTokens: [ObjectIdentifier: String] = [:]
    private var groups: [ChromeWindowGroup] = []

    init() {
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification, NSWindow.didResizeNotification] {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] note in
                guard let self, let window = note.object as? NSWindow else { return }
                if name == NSWindow.didBecomeKeyNotification,
                   self.welcomeWindow == nil, window.identifier?.rawValue == "library",
                   let reopenWelcome = self.reopenWelcome {
                    self.registerWelcome(window, reopen: reopenWelcome)
                    return
                }
                guard let group = self.group(containing: window) else { return }
                if name == NSWindow.didBecomeKeyNotification, group.selected !== window {
                    self.selectWindow(window)
                } else {
                    self.objectWillChange.send()
                    self.refreshChrome()
                }
            })
        }
        observers.append(NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: nil, queue: .main
        ) { [weak self] note in
            if let window = note.object as? NSWindow { self?.windowClosed(window) }
        })
        titlebarMouseMonitor = NSEvent.addLocalMonitorForEvents(
            matching: [.leftMouseDown, .leftMouseDragged, .leftMouseUp]
        ) { [weak self] event in
            guard let self else { return event }
            switch event.type {
            case .leftMouseDown:
                self.pressedCloseWindow = nil
                guard let window = event.window,
                      let button = self.closeButton(in: window, at: event.locationInWindow) else { return event }
                self.pressedCloseWindow = window
                button.highlight(true)
                return nil
            case .leftMouseDragged:
                if let window = self.pressedCloseWindow {
                    window.standardWindowButton(.closeButton)?.highlight(
                        self.closeButton(in: window, at: event.locationInWindow) != nil)
                    return nil
                }
            case .leftMouseUp:
                if let window = self.pressedCloseWindow {
                    self.pressedCloseWindow = nil
                    window.standardWindowButton(.closeButton)?.highlight(false)
                    if event.window === window,
                       self.closeButton(in: window, at: event.locationInWindow) != nil {
                        self.requestClose(window)
                    }
                    return nil
                }
            default: break
            }
            return event
        }
    }

    deinit {
        observers.forEach(NotificationCenter.default.removeObserver)
        if let titlebarMouseMonitor { NSEvent.removeMonitor(titlebarMouseMonitor) }
    }

    /// AppKit's close control can flash without closing a SwiftUI scene window. The monitor
    /// recognizes its press and release; moving the pointer away cancels the close.
    func closeButton(in window: NSWindow, at point: NSPoint) -> NSButton? {
        guard group(containing: window) != nil, window.attachedSheet == nil else { return nil }
        guard let button = window.standardWindowButton(.closeButton),
              button.isEnabled, !button.isHidden,
              button.convert(button.bounds, to: nil).contains(point) else { return nil }
        return button
    }

    func requestClose(_ window: NSWindow) {
        guard group(containing: window) != nil, window.attachedSheet == nil,
              let closeButton = window.standardWindowButton(.closeButton),
              closeButton.isEnabled, !closeButton.isHidden else { return }
        if window === welcomeWindow || placeholders.values.contains(where: { $0.window === window }) {
            window.close()
        } else {
            window.performClose(nil)
        }
    }

    func registerWelcome(_ window: NSWindow, reopen: @escaping () -> Void) {
        reopenWelcome = reopen
        guard welcomeWindow !== window else { return }
        let shouldSelect = selectReopenedWelcome
        selectReopenedWelcome = false
        let anchor = pendingWelcomeAnchor ?? tabAnchor(excluding: window)
        pendingWelcomeAnchor = nil
        welcomeWindow = window
        configure(window, title: AppLocalization.string("Главная", defaultValue: "Home"))
        if let anchor, let group = group(containing: anchor) {
            group.windows.insert(window, at: 0)
            if shouldSelect { selectWindow(window) }
            else { window.orderOut(nil); refreshChrome() }
        } else {
            attach(window, to: nil)
        }
    }

    func open(_ machine: MachineController) {
        library?.selection = machine.id
        if let display = windowCenter?.window(for: machine) {
            selectWindow(display.display.window)
            return
        }
        if let existing = placeholders[machine.id] {
            selectWindow(existing.window)
            return
        }
        guard let library else { return }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 820, height: 540),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.center()
        window.contentView = NSHostingView(rootView: MachineOverviewView(machine: machine, library: library, showSnapshots: { [weak self, weak library] in
            self?.activateWelcome()
            DispatchQueue.main.async { library?.pendingSnapshots = machine }
        }, showNetwork: { [weak self, weak library] in
            self?.activateWelcome()
            DispatchQueue.main.async { library?.pendingNetworkEdit = machine }
        }, showAdditionalDisks: { [weak self, weak library] in
            self?.activateWelcome()
            DispatchQueue.main.async { library?.pendingAdditionalDisks = machine }
        })
            .environment(\.locale, AppLocalization.locale))
        configure(window, title: machine.displayName)
        let holder = MachinePlaceholderWindow(window: window, machineID: machine.id) { [weak self] id in
            self?.placeholders[id] = nil
        }
        window.delegate = holder
        placeholders[machine.id] = holder
        attach(window, to: tabAnchor(excluding: window))
    }

    func activateWelcome(nextTo anchor: NSWindow? = NSApp.keyWindow) {
        if let welcomeWindow {
            if let anchor, anchor !== welcomeWindow,
               let destination = group(containing: anchor),
               let source = group(containing: welcomeWindow), source !== destination {
                source.windows.removeAll { $0 === welcomeWindow }
                if source.windows.isEmpty {
                    groups.removeAll { $0 === source }
                } else if source.selected === welcomeWindow {
                    let next = source.windows[0]
                    source.selected = next
                    next.setFrame(welcomeWindow.frame, display: false)
                    next.makeKeyAndOrderFront(nil)
                }
                destination.windows.insert(welcomeWindow, at: 0)
            }
            selectWindow(welcomeWindow)
        } else {
            pendingWelcomeAnchor = anchor
            selectReopenedWelcome = true
            reopenWelcome?()
        }
    }

    /// The display window keeps its Metal, frame-reader and input ownership across tab transitions.
    func attachDisplay(_ controller: MachineWindowController, replacing old: MachineWindowController?) {
        let window = controller.display.window
        configure(window, title: controller.machine.displayName)
        updateDisplayBadge(controller)
        if let placeholder = placeholders[controller.machine.id] {
            replace(placeholder.window, with: window)
            placeholder.window.close()
        } else if let old {
            replace(old.display.window, with: window)
        } else {
            attach(window, to: tabAnchor(excluding: window))
        }
    }

    func displayClosed() { refreshChrome(); objectWillChange.send() }

    func updateDisplayBadge(_ controller: MachineWindowController) {
        guard let model = chromeModel(for: controller.display.window) else { return }
        if controller.runState == .running {
            model.detail = AppLocalization.string(controller.isCaptured ? "display.input.captured" : "display.input.free",
                                                  defaultValue: controller.isCaptured ? "Input captured" : "Input released")
            model.shortcut = CaptureChord.symbols
        } else {
            model.detail = MachinePresentation.stateText(controller.runState)
            model.shortcut = nil
        }
    }

    func detachActive() {
        guard let key = NSApp.keyWindow else { return }
        detachWindow(key)
    }

    func mergeAll() {
        guard groups.count > 1 else { return }
        let anchor = NSApp.keyWindow.flatMap(group(containing:)) ?? groups[0]
        for group in groups where group !== anchor {
            for window in group.windows {
                window.orderOut(nil)
                anchor.windows.append(window)
            }
        }
        groups = [anchor]
        anchor.selected.makeKeyAndOrderFront(nil)
        refreshChrome()
    }

    var hasDetachedTab: Bool {
        guard let key = NSApp.keyWindow else { return false }
        return (group(containing: key)?.windows.count ?? 0) > 1
    }
    var canMerge: Bool { groups.count > 1 }
    var activeMachine: MachineController? {
        guard let key = NSApp.keyWindow,
              let id = placeholders.values.first(where: { $0.window === key })?.machineID else { return nil }
        return library?.machines.first { $0.id == id }
    }

    private var managedWindows: [NSWindow] {
        [welcomeWindow].compactMap { $0 }
            + placeholders.values.map(\.window)
            + (windowCenter?.managedWindows ?? [])
    }

    private func group(containing window: NSWindow) -> ChromeWindowGroup? {
        groups.first { $0.windows.contains(where: { $0 === window }) }
    }

    private func tabAnchor(excluding window: NSWindow) -> NSWindow? {
        if let key = NSApp.keyWindow, key !== window, group(containing: key) != nil { return key }
        if let welcomeWindow, welcomeWindow !== window, group(containing: welcomeWindow) != nil { return welcomeWindow }
        return groups.first?.selected
    }

    /// AppKit owns each real window. The workspace only controls which one is visible in a logical tab group.
    func attach(_ window: NSWindow, to anchor: NSWindow?) {
        if let anchor, let group = group(containing: anchor) {
            group.windows.append(window)
            selectWindow(window)
        } else {
            groups.append(ChromeWindowGroup(window))
            window.makeKeyAndOrderFront(nil)
            refreshChrome()
        }
    }

    private func replace(_ old: NSWindow, with window: NSWindow) {
        guard let group = group(containing: old),
              let index = group.windows.firstIndex(where: { $0 === old }) else {
            attach(window, to: tabAnchor(excluding: window))
            return
        }
        group.windows[index] = window
        window.setFrame(old.frame, display: false)
        if group.selected === old {
            group.selected = window
            old.orderOut(nil)
            window.makeKeyAndOrderFront(nil)
        } else {
            window.orderOut(nil)
        }
        refreshChrome()
    }

    private func selectWindow(_ window: NSWindow) {
        guard let group = group(containing: window) else { return }
        if group.selected !== window {
            let previous = group.selected
            group.selected = window
            window.setFrame(previous.frame, display: false)
            previous.orderOut(nil)
        }
        window.makeKeyAndOrderFront(nil)
        refreshChrome()
    }

    private func detachWindow(_ window: NSWindow) {
        guard let group = group(containing: window), group.windows.count > 1,
              let index = group.windows.firstIndex(where: { $0 === window }) else { return }
        group.windows.remove(at: index)
        if group.selected === window {
            let next = group.windows[min(index, group.windows.count - 1)]
            group.selected = next
            next.setFrame(window.frame, display: false)
            next.makeKeyAndOrderFront(nil)
        }
        groups.append(ChromeWindowGroup(window))
        window.setFrame(window.frame.offsetBy(dx: 24, dy: -24), display: false)
        window.makeKeyAndOrderFront(nil)
        refreshChrome()
    }

    private func windowClosed(_ window: NSWindow) {
        if pressedCloseWindow === window { pressedCloseWindow = nil }
        if welcomeWindow === window { welcomeWindow = nil }
        guard let group = group(containing: window),
              let index = group.windows.firstIndex(where: { $0 === window }) else { return }
        group.windows.remove(at: index)
        tabTokens[ObjectIdentifier(window)] = nil
        if group.windows.isEmpty {
            groups.removeAll { $0 === group }
            if groups.isEmpty { AppLifecycle.noteClosedFinalWindow() }
        } else if group.selected === window {
            let next = group.windows[min(index, group.windows.count - 1)]
            group.selected = next
            next.setFrame(window.frame, display: false)
            next.makeKeyAndOrderFront(nil)
        }
        refreshChrome()
    }

    private func configure(_ window: NSWindow, title: String) {
        window.tabbingIdentifier = Self.tabbingIdentifier
        window.tabbingMode = .disallowed
        window.title = title
        window.tab.title = title
        window.titleVisibility = .hidden
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        if window.toolbar == nil {
            let toolbar = NSToolbar(identifier: "dev.opendesk.chrome-titlebar")
            toolbar.showsBaselineSeparator = false
            window.toolbar = toolbar
        }
        window.toolbarStyle = .unifiedCompact
        window.backgroundColor = ChromePalette.header
        if !(window.contentView is ChromeSafeContentView), let content = window.contentView {
            let wrapper = ChromeSafeContentView()
            window.contentView = wrapper
            wrapper.install(content, below: window.contentLayoutGuide as! NSLayoutGuide)
        }
        if chromeModel(for: window) == nil {
            window.addTitlebarAccessoryViewController(ChromeTitlebarAccessory(window: window, workspace: self))
        }
    }

    private func chromeModel(for window: NSWindow) -> ChromeTabModel? {
        (window.titlebarAccessoryViewControllers.first as? ChromeTitlebarAccessory)?.model
    }

    private func refreshChrome() {
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            for group in self.groups {
                let tabs = group.windows.map { ChromeTab(id: ObjectIdentifier($0), token: self.token(for: $0),
                                                        title: $0.tab.title, isWelcome: $0 === self.welcomeWindow) }
                for window in group.windows {
                    let accessory = window.titlebarAccessoryViewControllers.first as? ChromeTitlebarAccessory
                    accessory?.updateWidth(for: window)
                    let model = accessory?.model
                    model?.tabs = tabs
                    model?.selectedID = ObjectIdentifier(group.selected)
                }
            }
            self.objectWillChange.send()
        }
    }

    fileprivate func selectTab(_ id: ObjectIdentifier, from source: NSWindow) {
        guard let target = group(containing: source)?.windows.first(where: { ObjectIdentifier($0) == id }) else { return }
        selectWindow(target)
    }

    fileprivate func closeTab(_ id: ObjectIdentifier, from source: NSWindow) {
        guard let target = group(containing: source)?.windows.first(where: { ObjectIdentifier($0) == id }) else { return }
        requestClose(target)
    }

    func detachTab(_ id: ObjectIdentifier, from source: NSWindow) {
        guard let target = group(containing: source)?.windows.first(where: { ObjectIdentifier($0) == id }) else { return }
        detachWindow(target)
    }

    private func token(for window: NSWindow) -> String {
        let id = ObjectIdentifier(window)
        if let token = tabTokens[id] { return token }
        let token = UUID().uuidString
        tabTokens[id] = token
        return token
    }

    fileprivate func mergeDraggedTab(_ token: String, onto destination: NSWindow) {
        guard let sourceID = tabTokens.first(where: { $0.value == token })?.key,
              let source = managedWindows.first(where: { ObjectIdentifier($0) == sourceID }),
              let sourceGroup = group(containing: source), let targetGroup = group(containing: destination),
              sourceGroup !== targetGroup else { return }
        let wasSelected = sourceGroup.selected === source
        sourceGroup.windows.removeAll { $0 === source }
        if sourceGroup.windows.isEmpty {
            groups.removeAll { $0 === sourceGroup }
        } else if wasSelected {
            let next = sourceGroup.windows[0]
            sourceGroup.selected = next
            next.setFrame(source.frame, display: false)
            next.makeKeyAndOrderFront(nil)
        }
        targetGroup.windows.append(source)
        selectWindow(source)
    }

    private func reconcileMachines(keeping ids: Set<String>) {
        for (id, placeholder) in placeholders where !ids.contains(id) { placeholder.window.close() }
        windowCenter?.closeUnlistedWindows(keeping: ids)
    }
}

private final class ChromeWindowGroup {
    var windows: [NSWindow]
    var selected: NSWindow
    init(_ window: NSWindow) { windows = [window]; selected = window }
}

private enum ChromePalette {
    static let header = NSColor(srgbRed: 38/255, green: 48/255, blue: 106/255, alpha: 1)
    static let active = Color(red: 53/255, green: 67/255, blue: 132/255)
    static let text = Color(red: 232/255, green: 236/255, blue: 247/255)
    static let muted = Color(red: 181/255, green: 193/255, blue: 230/255)
}

private struct ChromeTab: Identifiable {
    let id: ObjectIdentifier
    let token: String
    let title: String
    let isWelcome: Bool
}

private final class ChromeTabModel: ObservableObject {
    weak var window: NSWindow?
    weak var workspace: MachineTabWorkspace?
    @Published var tabs: [ChromeTab] = []
    @Published var selectedID: ObjectIdentifier?
    @Published var detail: String?
    @Published var shortcut: String?

    init(window: NSWindow, workspace: MachineTabWorkspace) {
        self.window = window
        self.workspace = workspace
    }

    func select(_ id: ObjectIdentifier) { if let window { workspace?.selectTab(id, from: window) } }
    func close(_ id: ObjectIdentifier) { if let window { workspace?.closeTab(id, from: window) } }
    func detach(_ id: ObjectIdentifier) { if let window { workspace?.detachTab(id, from: window) } }
    func mergeDragged(_ token: String) { if let window { workspace?.mergeDraggedTab(token, onto: window) } }
    func newTab() { if let window { workspace?.activateWelcome(nextTo: window) } }
    func merge() { workspace?.mergeAll() }
}

/// The left accessory shares the compact unified toolbar row with the standard window buttons.
private final class ChromeTitlebarAccessory: NSTitlebarAccessoryViewController {
    let model: ChromeTabModel

    init(window: NSWindow, workspace: MachineTabWorkspace) {
        model = ChromeTabModel(window: window, workspace: workspace)
        super.init(nibName: nil, bundle: nil)
        layoutAttribute = .left
        view = ChromeTitlebarHostingView(rootView: ChromeTitlebar(model: model)
            .environment(\.locale, AppLocalization.locale))
        view.frame = NSRect(x: 0, y: 0, width: max(0, window.frame.width - 90), height: 42)
    }

    func updateWidth(for window: NSWindow) {
        let width = max(0, window.frame.width - 90)
        if view.frame.width != width { view.setFrameSize(NSSize(width: width, height: view.frame.height)) }
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }
}

/// The accessory occupies the full width; route traffic-light clicks to AppKit's buttons.
private final class ChromeTitlebarHostingView<Content: View>: NSHostingView<Content> {
    override func hitTest(_ point: NSPoint) -> NSView? {
        if let window {
            let localPoint = convert(point, from: superview)
            for type: NSWindow.ButtonType in [.closeButton, .miniaturizeButton, .zoomButton] {
                if let button = window.standardWindowButton(type),
                   convert(button.bounds, from: button).insetBy(dx: -10, dy: -10).contains(localPoint) {
                    return button
                }
            }
        }
        return super.hitTest(point)
    }
}

/// The full-size window draws blue behind the titlebar. Its actual content stays in AppKit's
/// content layout area, so the Metal viewport and input coordinates exclude that titlebar.
private final class ChromeSafeContentView: NSView {
    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.backgroundColor = ChromePalette.header.cgColor
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }

    func install(_ content: NSView, below guide: NSLayoutGuide) {
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: leadingAnchor),
            content.trailingAnchor.constraint(equalTo: trailingAnchor),
            content.bottomAnchor.constraint(equalTo: bottomAnchor),
            content.topAnchor.constraint(equalTo: guide.topAnchor),
        ])
    }
}

private struct ChromeTitlebar: View {
    @ObservedObject var model: ChromeTabModel

    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            Menu {
                Button(AppLocalization.string("Новая вкладка", defaultValue: "New Tab")) { model.newTab() }
                if model.tabs.count > 1, let selected = model.selectedID {
                    Button(AppLocalization.string("Открепить вкладку", defaultValue: "Move Tab to New Window")) { model.detach(selected) }
                }
                Button(AppLocalization.string("Объединить все вкладки", defaultValue: "Merge All Windows")) { model.merge() }
            } label: {
                Image(systemName: "chevron.down")
                    .font(.system(size: 12, weight: .semibold))
                    .frame(width: 28, height: 28)
                    .background(.white.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .frame(width: 28, height: 28)
            .fixedSize()
            .accessibilityLabel(AppLocalization.string("Действия с вкладками", defaultValue: "Tab Actions"))

            if model.tabs.count > 1 {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(alignment: .center, spacing: 4) {
                        ForEach(model.tabs) { tab in
                            ChromeTabButton(tab: tab, selected: model.selectedID == tab.id, model: model)
                        }
                        newTabButton
                    }
                }
                .frame(height: 38)
            } else {
                HStack(spacing: 8) {
                    SmallBrandMark(monochrome: true).frame(width: 16, height: 16)
                    Text("OPEN DESKTOP")
                        .font(.system(size: 11, weight: .semibold, design: .monospaced))
                        .tracking(0.6)
                }
                newTabButton
            }
            Spacer(minLength: 0)
            if let detail = model.detail {
                HStack(spacing: 7) {
                    Text(detail)
                    if let shortcut = model.shortcut {
                        Text(shortcut).font(.system(size: 11, weight: .semibold, design: .monospaced))
                    }
                }
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(ChromePalette.muted)
                .lineLimit(1)
            }
        }
        .foregroundStyle(ChromePalette.text)
        .padding(.leading, 8)
        .padding(.trailing, 16)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(Color(nsColor: ChromePalette.header))
        .onDrop(of: [UTType.utf8PlainText], isTargeted: nil) { providers in
            guard let provider = providers.first else { return false }
            _ = provider.loadObject(ofClass: NSString.self) { object, _ in
                guard let value = object as? String,
                      value.hasPrefix("dev.opendesk.tab:") else { return }
                DispatchQueue.main.async { model.mergeDragged(String(value.dropFirst("dev.opendesk.tab:".count))) }
            }
            return true
        }
    }

    private var newTabButton: some View {
        Button { model.newTab() } label: {
            Image(systemName: "plus")
                .font(.system(size: 12, weight: .medium))
                .frame(width: 28, height: 28)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(AppLocalization.string("Новая вкладка", defaultValue: "New Tab"))
    }
}

private struct ChromeTabButton: View {
    let tab: ChromeTab
    let selected: Bool
    @ObservedObject var model: ChromeTabModel
    @State private var hovered = false

    var body: some View {
        HStack(spacing: 3) {
            Button { model.select(tab.id) } label: {
                HStack(spacing: 9) {
                    Image(systemName: tab.isWelcome ? "square.grid.2x2" : "desktopcomputer")
                        .font(.system(size: 12, weight: .medium))
                    Text(tab.title).font(.system(size: 12, weight: .medium)).lineLimit(1)
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(AppLocalization.format("tabs.accessibility.tab", defaultValue: "Tab %@", arguments: [tab.title]))
            Button { model.close(tab.id) } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .frame(width: 22, height: 22)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .opacity(selected || hovered ? 1 : 0)
            .accessibilityLabel(AppLocalization.format("tabs.accessibility.close", defaultValue: "Close tab %@", arguments: [tab.title]))
        }
        .padding(.horizontal, 12)
        .frame(width: 210, height: 38)
        .background(selected ? ChromePalette.active : (hovered ? .white.opacity(0.08) : .clear),
                    in: RoundedRectangle(cornerRadius: 10))
        .onHover { hovered = $0 }
        .simultaneousGesture(DragGesture(minimumDistance: 15).onEnded { value in
            if abs(value.translation.height) > 34 { model.detach(tab.id) }
        })
        .onDrag { NSItemProvider(object: NSString(string: "dev.opendesk.tab:\(tab.token)")) }
        .contextMenu {
            Button(AppLocalization.string("Открепить вкладку", defaultValue: "Move Tab to New Window")) { model.detach(tab.id) }
            Button(AppLocalization.string("Объединить все вкладки", defaultValue: "Merge All Windows")) { model.merge() }
            Divider()
            Button(AppLocalization.string("Закрыть вкладку", defaultValue: "Close Tab")) { model.close(tab.id) }
        }
    }
}

private final class MachinePlaceholderWindow: NSObject, NSWindowDelegate {
    let window: NSWindow
    let machineID: String
    let onClose: (String) -> Void

    init(window: NSWindow, machineID: String, onClose: @escaping (String) -> Void) {
        self.window = window
        self.machineID = machineID
        self.onClose = onClose
    }

    func windowWillClose(_ notification: Notification) { onClose(machineID) }
}

/// Supplies the NSWindow created by SwiftUI without taking over SwiftUI's window delegate.
struct WelcomeWindowReader: NSViewRepresentable {
    let onWindow: (NSWindow) -> Void

    func makeNSView(context: Context) -> WindowReportingView { WindowReportingView(onWindow: onWindow) }
    func updateNSView(_ view: WindowReportingView, context: Context) { view.onWindow = onWindow }
}

final class WindowReportingView: NSView {
    var onWindow: (NSWindow) -> Void
    init(onWindow: @escaping (NSWindow) -> Void) { self.onWindow = onWindow; super.init(frame: .zero) }
    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used") }
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window { DispatchQueue.main.async { [weak self, weak window] in
            if let self, let window { self.onWindow(window) }
        } }
    }
}

private struct MachineOverviewView: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var library: LibraryModel
    let showSnapshots: () -> Void
    let showNetwork: () -> Void
    let showAdditionalDisks: () -> Void
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                Text("VM")
                    .font(.system(size: 11, weight: .semibold, design: .monospaced))
                    .tracking(1.2)
                    .foregroundColor(BrandPalette.trace(colorScheme))
                VStack(alignment: .leading, spacing: 20) {
                    MachineRowView(machine: machine, hasIdentityConflict: library.conflictingIDs.contains(machine.id))
                    Divider()
                    HStack(spacing: 10) {
                        if machine.allows(.start) {
                            Button { machine.start() } label: { Label(AppLocalization.string("Запустить", defaultValue: "Start"), systemImage: "play.fill") }
                                .buttonStyle(.borderedProminent)
                        }
                        if machine.allows(.pause) {
                            Button { machine.pause() } label: { Label(AppLocalization.string("Приостановить", defaultValue: "Pause"), systemImage: "pause.fill") }
                        }
                        if machine.allows(.resume) {
                            Button { machine.resume() } label: { Label(AppLocalization.string("Продолжить", defaultValue: "Resume"), systemImage: "play.fill") }
                        }
                        if machine.allows(.stop) {
                            Button { machine.stop() } label: { Label(AppLocalization.string("Остановить", defaultValue: "Stop"), systemImage: "stop.fill") }
                        }
                        if machine.allows(.abort) {
                            Button(AppLocalization.string("Прервать запуск", defaultValue: "Abort launch")) { machine.abort() }
                        }
                    }
                    if machine.config?.machineProfile == .windowsX64 {
                        Button(action: showSnapshots) {
                            Label(AppLocalization.string("snapshot.title", defaultValue: "Snapshots…"), systemImage: "camera")
                        }
                        .disabled(!machine.allowsSnapshots)
                        .help(AppLocalization.string("snapshot.stopped", defaultValue: "Available when the Windows machine is stopped and no operation is in progress."))
                    }
                    if machine.config?.machineProfile == .windowsX64 {
                        Button(action: showNetwork) {
                            Label(AppLocalization.string("network.title", defaultValue: "Network…"), systemImage: "network")
                        }
                        .disabled(!machine.allowsVcpuCountEdit)
                        .help(AppLocalization.string("network.stopped", defaultValue: "Stop the Windows machine before changing its network."))
                    }
                    if machine.config?.machineProfile == .windowsX64 {
                        Button(action: showAdditionalDisks) {
                            Label(AppLocalization.string("disks.menu", defaultValue: "NVMe disks…"), systemImage: "internaldrive")
                        }
                        .disabled(!machine.allowsVcpuCountEdit)
                        .help(AppLocalization.string("disks.stopped", defaultValue: "Stop the Windows machine before changing disks."))
                    }
                    Text(AppLocalization.string("Дисплей появится в этой вкладке после запуска VM.", defaultValue: "The display will appear in this tab when the VM starts."))
                        .font(.caption).foregroundColor(.secondary)
                }
                .padding(24)
                .background(BrandPalette.surfaceRaised(colorScheme), in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(BrandPalette.line(colorScheme), lineWidth: 1))
            }
            .frame(maxWidth: 760, alignment: .leading)
            .padding(36)
            .frame(maxWidth: .infinity, alignment: .top)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BrandPalette.grid(colorScheme))
    }
}

struct MachineTabCommands: Commands {
    @ObservedObject var tabs: MachineTabWorkspace

    var body: some Commands {
        CommandMenu(AppLocalization.string("Вкладки", defaultValue: "Tabs")) {
            Button(AppLocalization.string("Открепить вкладку", defaultValue: "Move Tab to New Window")) { tabs.detachActive() }
                .disabled(!tabs.hasDetachedTab)
            Button(AppLocalization.string("Объединить все вкладки", defaultValue: "Merge All Windows")) { tabs.mergeAll() }
                .disabled(!tabs.canMerge)
        }
    }
}
