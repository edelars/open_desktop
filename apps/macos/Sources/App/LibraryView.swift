import AppKit
import ODShared
import SwiftUI
import ODLocalization

/// The window of the application (S11-06b): the list of machines, the actions on the selected one, the empty library.
/// Actions are available by the table of CONTROL_PROTOCOL_V2.md 7.2 (`MachineActionTable`), in the context menu, in the toolbar and in
/// the menu "Машина". "Создать машину…" opens the wizard (S11-08b, `CreateMachineWizard`).
struct LibraryView: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    @Environment(\.openWindow) private var openWindow
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                HStack(spacing: 14) {
                    BrandMark()
                        .frame(width: 44, height: 44)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text("OPEN DESKTOP")
                            .font(.system(size: 11, weight: .semibold, design: .monospaced))
                            .tracking(1.2)
                            .foregroundColor(BrandPalette.trace(colorScheme))
                        Text(AppLocalization.string("Ваши VM", defaultValue: "Your VMs"))
                            .font(.system(size: 34, weight: .semibold, design: .serif))
                    }
                    Spacer()
                }
                .padding(.top, 12)

                HStack(alignment: .top, spacing: 16) {
                    welcomeAction(
                        "Открыть VM", subtitle: "Выбрать пакет .odvm", symbol: "folder",
                        prominent: true) {
                            if model.presentOpenPanel(), let machine = model.selected { tabs.open(machine) }
                        }
                    welcomeAction(
                        "Создать VM", subtitle: "Настроить новую VM", symbol: "plus",
                        prominent: false) { model.presentingCreate = true }
                }

            if let banner = model.banner {
                HStack(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(banner).font(.callout).textSelection(.enabled)
                        if let details = model.bannerDetails {
                            DisclosureGroup(AppLocalization.string("Подробности", defaultValue: "Details")) {
                                Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                            }
                            .font(.caption)
                        }
                    }
                    Spacer()
                    Button(AppLocalization.string("Скрыть", defaultValue: "Dismiss")) { model.dismissBanner() }.buttonStyle(.link)
                }
                .padding(14)
                .background(Color.orange.opacity(0.15), in: RoundedRectangle(cornerRadius: 8))
            }
            if let memory = model.memoryBanner {
                // S11-12: the system is short of memory. The words offer to stop machines; nothing is stopped by the application.
                HStack(alignment: .firstTextBaseline) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(memory.title).font(.callout.bold())
                        Text(memory.message).font(.callout).textSelection(.enabled)
                    }
                    Spacer()
                    Button(AppLocalization.string("Скрыть", defaultValue: "Dismiss")) { model.dismissMemoryBanner() }.buttonStyle(.link)
                }
                .padding(14)
                .background(Color.yellow.opacity(0.2), in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("memory-pressure-banner")
            }
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Text(AppLocalization.string("Недавние VM", defaultValue: "Recent VMs"))
                            .font(.system(size: 18, weight: .semibold))
                        Spacer()
                        Button(AppLocalization.string("Обновить", defaultValue: "Refresh")) { model.refresh() }
                            .buttonStyle(.link)
                    }
                    if model.machines.isEmpty {
                        EmptyLibraryView(model: model)
                    } else {
                        VStack(spacing: 0) {
                            ForEach(model.machines) { machine in
                                Button { tabs.open(machine) } label: {
                                    HStack(spacing: 12) {
                                        MachineRowView(
                                            machine: machine,
                                            hasIdentityConflict: model.conflictingIDs.contains(machine.id),
                                            onRetryInstall: { model.pendingInstallRetry = $0 },
                                            onFinishInstall: { model.pendingInstallFinish = $0 })
                                        Image(systemName: "arrow.up.right")
                                            .font(.caption)
                                            .foregroundColor(.secondary)
                                    }
                                    .padding(.horizontal, 16)
                                    .padding(.vertical, 10)
                                    .contentShape(Rectangle())
                                }
                                .buttonStyle(.plain)
                                .contextMenu { MachineActionButtons(machine: machine, model: model) }
                                if machine.id != model.machines.last?.id { Divider().padding(.leading, 16) }
                            }
                        }
                        .modifier(WelcomeGlass())
                    }
                }
                DisclosureGroup(AppLocalization.string("О приложении и диагностике", defaultValue: "About the app and diagnostics")) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(AppLocalization.string("Open Desktop · собственный движок x86-64 для Apple Silicon", defaultValue: "Open Desktop · a native x86-64 engine for Apple silicon"))
                        Text(vmhostDescription).textSelection(.enabled)
                        Text(AppLocalization.string("Состояние VM поступает от VMHost; окно показывает полученные кадры.", defaultValue: "VM status comes from VMHost; the window displays received frames."))
                    }
                    .font(.caption)
                    .foregroundColor(.secondary)
                    .padding(.top, 8)
                }
                .font(.caption)
                .padding(.bottom, 20)
            }
            .frame(maxWidth: 900, alignment: .leading)
            .padding(.horizontal, 36)
            .frame(maxWidth: .infinity)
        }
        .frame(minWidth: 640, minHeight: 460)
        .background(BrandPalette.grid(colorScheme))
        .background(WelcomeWindowReader { window in
            tabs.registerWelcome(window) { openWindow(id: "library") }
        })
        .sheet(item: $model.pendingInstallFinish) { machine in
            InstallFinishSheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingInstallRetry) { machine in
            InstallRetrySheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingDelete) { machine in
            DeleteMachineSheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingUSBStorage) { machine in
            if let channel = machine.usbStorage { USBStorageSheet(machine: machine, channel: channel) }
        }
        .sheet(item: $model.pendingAdditionalDisks) { machine in
            AdditionalDisksSheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingNetworkEdit) { machine in
            NetworkEditSheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingSnapshots) { machine in
            SnapshotSheet(machine: machine, model: model)
        }
        .sheet(item: $model.pendingVcpuEdit) { machine in
            VcpuCountEditSheet(machine: machine, model: model)
        }
        .sheet(isPresented: $model.presentingCreate) {
            CreateMachineWizard(library: model) { model.presentingCreate = false }
        }
        .onChange(of: model.selection) { _, id in
            if let id, let machine = model.machines.first(where: { $0.id == id }) { tabs.open(machine) }
        }
    }

    private func welcomeAction(
        _ title: String, subtitle: String, symbol: String, prominent: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Image(systemName: symbol)
                    .font(.system(size: 19, weight: .medium))
                    .frame(width: 28)
                VStack(alignment: .leading, spacing: 4) {
                    Text(AppLocalization.string(title, defaultValue: title)).font(.system(size: 15, weight: .semibold))
                    Text(AppLocalization.string(subtitle, defaultValue: subtitle)).font(.caption).foregroundColor(.secondary)
                }
                Spacer(minLength: 0)
            }
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .buttonStyle(.plain)
        .modifier(WelcomeGlass())
        .overlay(alignment: .bottom) {
            if prominent { Rectangle().fill(BrandPalette.trace(colorScheme)).frame(height: 2).padding(.horizontal, 16) }
        }
    }

    private var vmhostDescription: String {
        let origin = model.vmhost.source == .argument ? "--vmhost" : "bundle"
        let state = AppLocalization.string(model.vmhost.isExecutable ? "vmhost.state.found" : "vmhost.state.missing",
                                           defaultValue: model.vmhost.isExecutable ? "found" : "not found")
        return AppLocalization.format("library.vmhost_description", defaultValue: "VMHost (%@, %@): %@",
                                      arguments: [origin, state, model.vmhost.url.path])
    }
}

enum BrandPalette {
    static func grid(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 30/255, green: 36/255, blue: 66/255) : .white
    }

    static func surfaceRaised(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 40/255, green: 48/255, blue: 82/255) : .white
    }

    static func line(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 66/255, green: 75/255, blue: 116/255)
            : Color(red: 211/255, green: 216/255, blue: 226/255)
    }

    static func traceTint(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 38/255, green: 48/255, blue: 106/255)
            : Color(red: 228/255, green: 233/255, blue: 251/255)
    }
    static func ink(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 232/255, green: 236/255, blue: 247/255)
            : Color(red: 26/255, green: 34/255, blue: 64/255)
    }

    static func trace(_ scheme: ColorScheme) -> Color {
        scheme == .dark ? Color(red: 143/255, green: 164/255, blue: 1)
            : Color(red: 47/255, green: 82/255, blue: 204/255)
    }
}

/// Simplified 16-unit brand mark for the title bar, matching od-mark-small.svg.
struct SmallBrandMark: View {
    @Environment(\.colorScheme) private var colorScheme
    var monochrome = false

    var body: some View {
        Canvas { context, size in
            let scale = min(size.width, size.height) / 16
            func bar(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ color: Color) {
                let rect = CGRect(x: x * scale, y: y * scale, width: width * scale, height: 2.5 * scale)
                context.fill(Path(roundedRect: rect, cornerRadius: 0.5 * scale), with: .color(color))
            }
            let ink = monochrome ? Color.white : BrandPalette.ink(colorScheme)
            let trace = monochrome ? Color.white : BrandPalette.trace(colorScheme)
            bar(2, 3, 3, ink)
            bar(6, 3, 8, ink)
            bar(2, 6.75, 12, trace)
            for x in [2.0, 5.25, 8.5, 11.75] { bar(x, 10.5, 2.25, ink) }
        }
    }
}

/// The three bars of docs/brand/assets/od-mark.svg, drawn at its original 48-unit proportions.
private struct BrandMark: View {
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Canvas { context, size in
            let scale = min(size.width, size.height) / 48
            func bar(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ color: Color) {
                let rect = CGRect(x: x * scale, y: y * scale, width: width * scale, height: 5.5 * scale)
                context.fill(Path(roundedRect: rect, cornerRadius: scale), with: .color(color))
            }
            for (x, width) in [(8.0, 3.0), (13, 9), (24, 5), (31, 9)] {
                bar(x, 11, width, BrandPalette.ink(colorScheme))
            }
            bar(8, 21.25, 32, BrandPalette.trace(colorScheme))
            for x in [8.0, 16.5, 25, 33.5] { bar(x, 31.5, 6.5, BrandPalette.ink(colorScheme)) }
        }
    }
}

struct WelcomeGlass: ViewModifier {
    func body(content: Content) -> some View {
        if #available(macOS 26.0, *) {
            content.glassEffect(.regular, in: .rect(cornerRadius: 12))
        } else {
            content.background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(.separator, lineWidth: 0.5))
        }
    }
}

/// The actions of one machine as buttons; the same list serves the context menu and the toolbar. Each one is active only when
/// `MachineActionTable` says so.
struct MachineActionButtons: View {
    let machine: MachineController?
    @ObservedObject var model: LibraryModel
    var includeDelete = true
    var showSnapshots: ((MachineController) -> Void)?
    var showNetwork: ((MachineController) -> Void)?
    var showAdditionalDisks: ((MachineController) -> Void)?
    var showUSB: ((MachineController) -> Void)?

    var body: some View {
        Button { machine?.start() } label: { Label(AppLocalization.string("Запустить", defaultValue: "Start"), systemImage: "play.fill") }
            .disabled(!(machine?.allows(.start) ?? false))
        Button { machine?.pause() } label: { Label(AppLocalization.string("Приостановить", defaultValue: "Pause"), systemImage: "pause.fill") }
            .disabled(!(machine?.allows(.pause) ?? false))
        Button { machine?.resume() } label: { Label(AppLocalization.string("Продолжить", defaultValue: "Resume"), systemImage: "playpause.fill") }
            .disabled(!(machine?.allows(.resume) ?? false))
        Button { machine?.stop() } label: { Label(AppLocalization.string("Остановить", defaultValue: "Stop"), systemImage: "stop.fill") }
            .disabled(!(machine?.allows(.stop) ?? false))
        Button { machine?.abort() } label: { Label(AppLocalization.string("Прервать запуск", defaultValue: "Abort launch"), systemImage: "xmark.circle") }
            .help(AppLocalization.string("Завершить процесс VMHost, который не дошёл до состояния «Запущена»",
                                         defaultValue: "Terminate the VMHost process if it never reaches the Running state"))
            .disabled(!(machine?.allows(.abort) ?? false))
        if let machine, machine.config?.machineProfile == .windowsX64 {
            Divider()
            Button {
                if let showUSB { showUSB(machine) } else { model.pendingUSBStorage = machine }
            } label: { Label(AppLocalization.string("usb.menu", defaultValue: "USB storage…"), systemImage: "externaldrive") }
            .disabled(machine.runState != .running || machine.usbStorage == nil)
            .help(AppLocalization.string("usb.running", defaultValue: "Available while interactive Windows is running."))
            Button {
                if let showSnapshots { showSnapshots(machine) } else { model.pendingSnapshots = machine }
            } label: {
                Label(AppLocalization.string("snapshot.title", defaultValue: "Snapshots…"), systemImage: "camera")
            }
            .disabled(!machine.allowsSnapshots)
            .help(AppLocalization.string("snapshot.stopped", defaultValue: "Available when the Windows machine is stopped and no operation is in progress."))
            Button {
                if let showNetwork { showNetwork(machine) } else { model.pendingNetworkEdit = machine }
            } label: {
                Label(AppLocalization.string("network.title", defaultValue: "Network…"), systemImage: "network")
            }
            .disabled(!machine.allowsVcpuCountEdit)
            .help(AppLocalization.string("network.stopped", defaultValue: "Stop the Windows machine before changing its network."))
            Button {
                if let showAdditionalDisks { showAdditionalDisks(machine) } else { model.pendingAdditionalDisks = machine }
            } label: {
                Label(AppLocalization.string("disks.menu", defaultValue: "NVMe disks…"), systemImage: "internaldrive")
            }
            .disabled(!machine.allowsVcpuCountEdit)
            .help(AppLocalization.string("disks.stopped", defaultValue: "Stop the Windows machine before changing disks."))
            Button { model.pendingVcpuEdit = machine } label: {
                Label(AppLocalization.string("machine.cpu-count-edit", defaultValue: "Change CPU cores…"), systemImage: "cpu")
            }
            .disabled(!machine.allowsVcpuCountEdit)
        }
        if includeDelete {
            Divider()
            Button(role: .destructive) { model.pendingDelete = machine } label: {
                Label(AppLocalization.string("Удалить VM…", defaultValue: "Remove VM…"), systemImage: "trash")
            }
                .disabled(!(machine?.allows(.delete) ?? false))
        }
    }
}

private struct NetworkEditSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var enabled: Bool
    @State private var failure: String?

    init(machine: MachineController, model: LibraryModel) {
        self.machine = machine
        self.model = model
        _enabled = State(initialValue: machine.config?.network == .nat)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("\(AppLocalization.string("network.heading", defaultValue: "Network")) — \(machine.displayName)").font(.title3.bold())
            Toggle(AppLocalization.string("network.enable", defaultValue: "Enable experimental NAT"), isOn: $enabled)
            Text(AppLocalization.string("network.warning", defaultValue: "Experimental NAT allows outgoing connections to the Mac's network, including the LAN and the Mac's non-loopback addresses. Windows connectivity has not yet been verified."))
                .font(.callout).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
            Text(AppLocalization.string("network.stopped", defaultValue: "Stop the Windows machine before changing its network."))
                .font(.caption).foregroundColor(.secondary)
            if let failure { Text(failure).foregroundColor(.red).textSelection(.enabled) }
            HStack {
                Button(AppLocalization.string("Отмена", defaultValue: "Cancel")) { dismiss() }.keyboardShortcut(.cancelAction)
                Spacer()
                Button(AppLocalization.string("machine.cpu-count-save", defaultValue: "Save")) {
                    do { try model.updateNetwork(for: machine, to: enabled ? .nat : .none); dismiss() }
                    catch { failure = String(describing: error) }
                }.disabled(!machine.allowsVcpuCountEdit).keyboardShortcut(.defaultAction)
            }
        }.padding(20).frame(width: 480)
    }
}

private struct VcpuCountEditSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var selectedCount: Int
    @State private var failure: String?

    init(machine: MachineController, model: LibraryModel) {
        self.machine = machine
        self.model = model
        _selectedCount = State(initialValue: machine.config?.vcpuCount ?? BundleConfigLimits.windowsDefaultVcpuCount)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(AppLocalization.string("machine.cpu-count-title", defaultValue: "CPU cores")).font(.title3).bold()
            Text(AppLocalization.string("machine.cpu-count-stopped-note", defaultValue: "Stop the machine before changing its CPU cores. The new value is saved to its configuration and used the next time it starts."))
                .font(.callout).foregroundColor(.secondary)
            Picker(AppLocalization.string("wizard.cpu-count", defaultValue: "CPU cores"), selection: $selectedCount) {
                Text(AppLocalization.string("wizard.cpu-count-2", defaultValue: "2 cores")).tag(2)
                Text(AppLocalization.string("wizard.cpu-count-4", defaultValue: "4 cores")).tag(4)
            }
            .pickerStyle(.segmented)
            if let failure {
                Text(failure).font(.callout).foregroundColor(.red).textSelection(.enabled)
            }
            HStack {
                Button(AppLocalization.string("Отмена", defaultValue: "Cancel")) { dismiss() }
                    .keyboardShortcut(.cancelAction)
                Spacer()
                Button(AppLocalization.string("machine.cpu-count-save", defaultValue: "Save"), action: save)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!machine.allowsVcpuCountEdit)
            }
        }
        .padding(20)
        .frame(width: 420)
    }

    private func save() {
        do {
            try model.updateVcpuCount(for: machine, to: selectedCount)
            dismiss()
        } catch {
            failure = (error as? CustomStringConvertible)?.description ?? String(describing: error)
        }
    }
}

/// Menu "Машина" of the application.
/// The actions act on the machine of the key machine window (S11-10), else on the machine selected in the library.
struct MachineCommands: Commands {
    @ObservedObject var model: LibraryModel
    @ObservedObject var windows: MachineWindowCenter
    @ObservedObject var tabs: MachineTabWorkspace
    @ObservedObject var conditions: HostConditions

    var body: some Commands {
        CommandMenu("VM") {
            Button(AppLocalization.string("Создать VM…", defaultValue: "Create VM…")) { tabs.activateWelcome(); model.presentingCreate = true }.keyboardShortcut("n")
            Button(AppLocalization.string("Открыть…", defaultValue: "Open…")) {
                if model.presentOpenPanel(), let machine = model.selected { tabs.open(machine) }
            }.keyboardShortcut("o")
            Divider()
            MachineActionButtons(machine: windows.active?.machine ?? tabs.activeMachine ?? model.selected, model: model, showSnapshots: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingSnapshots = machine }
            }, showNetwork: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingNetworkEdit = machine }
            }, showAdditionalDisks: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingAdditionalDisks = machine }
            }, showUSB: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingUSBStorage = machine }
            })
            Divider()
            // Control + Option + Command + G: the same chord captures here and releases inside the captured window (INPUT_TRANSPORT_V1.md 11).
            Button(windows.captureMenuTitle) { windows.toggleCapture() }
                .keyboardShortcut("g", modifiers: [.control, .option, .command])
                .disabled(!windows.canToggleCapture)
            // Profile 128: macOS keeps this chord, so the guest gets it from the menu (enabled while the input is captured).
            Button(AppLocalization.string("Отправить Ctrl+Alt+Del", defaultValue: "Send Ctrl+Alt+Del")) { windows.sendCtrlAltDelete() }
                .disabled(!windows.canSendCtrlAltDelete)
            Divider()
            // S11-12: on by default; a machine is paused (not stopped) before the sleep and resumed at the wake.
            Toggle(AppLocalization.string("Приостанавливать VM при сне", defaultValue: "Pause VMs when the Mac sleeps"), isOn: $conditions.pauseOnSleep)
            Divider()
            Button(AppLocalization.string("Обновить", defaultValue: "Refresh")) { model.refresh() }.keyboardShortcut("r")
        }
    }
}

/// Menu "Вид" (S11-10): how the frame of the key machine window is drawn, and full screen.
struct DisplayViewCommands: Commands {
    @ObservedObject var windows: MachineWindowCenter

    var body: some Commands {
        CommandMenu(AppLocalization.string("Вид", defaultValue: "View")) {
            ForEach(WindowScaling.allCases, id: \.self) { option in
                Toggle(option.menuTitle, isOn: Binding(
                    get: { windows.scaling == option },
                    set: { if $0 { windows.setScaling(option) } }))
                    .disabled(windows.active == nil)
            }
            Divider()
            Button(AppLocalization.string("Во весь экран", defaultValue: "Enter Full Screen")) { windows.toggleFullScreen() }
                .keyboardShortcut("f", modifiers: [.control, .command])
                .disabled(windows.active == nil)
        }
    }
}

extension LibraryModel {
    /// The one panel of "Открыть…" (the menu and the empty library): a machine directory `.odvm`.
    @discardableResult func presentOpenPanel() -> Bool {
        let panel = NSOpenPanel()
        panel.title = AppLocalization.string("Открыть VM", defaultValue: "Open VM")
        panel.message = AppLocalization.string("Выберите пакет VM (.odvm)", defaultValue: "Choose a VM bundle (.odvm)")
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url { return open(bundle: url) }
        return false
    }
}

/// The empty library: a hint and the action "Создать машину…" (the wizard, S11-08b).
struct EmptyLibraryView: View {
    @ObservedObject var model: LibraryModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Пока пусто", defaultValue: "Nothing here yet")).font(.headline)
            Text(AppLocalization.string("Откройте существующую VM или создайте новую. Она появится здесь для быстрого доступа.", defaultValue: "Open an existing VM or create a new one. It will appear here for quick access."))
                .font(.callout)
                .foregroundColor(.secondary)
        }
        .padding(24)
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(WelcomeGlass())
        .accessibilityIdentifier("empty-library")
    }
}

/// "Удалить машину…": the name of the bundle and the switch "удалить файлы с диска" (off by default: only from the library, the bundle
/// directory stays on the disk). A machine with `disks` gets the message about `unsupported_durability` and its files stay (before S9-06).
struct DeleteMachineSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @State private var deleteFiles = false
    @State private var failure: LibraryFailure?

    private var canDeleteFiles: Bool { LibraryModel.canDeleteFiles(of: machine) }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(AppLocalization.format("library.remove.prompt", defaultValue: "Remove VM “%@”?", arguments: [machine.displayName])).font(.headline)
            Text(AppLocalization.format("library.remove.path", defaultValue: "Folder: %@", arguments: [machine.entry.bundleURL.lastPathComponent]))
                .font(.callout).textSelection(.enabled)
            Toggle(AppLocalization.string("Удалить файлы с диска", defaultValue: "Delete files from disk"), isOn: $deleteFiles)
                .disabled(!canDeleteFiles)
            if !canDeleteFiles {
                let entry = ErrorCatalog.entry(for: .removalUnsupportedDurability)
                Text(AppLocalization.string(entry.explanationKey, defaultValue: entry.explanation)
                    + " " + AppLocalization.string(entry.actionKey, defaultValue: entry.action))
                    .font(.caption)
                    .foregroundColor(.orange)
            }
            Text(deleteFiles
                 ? AppLocalization.format("library.remove.confirm_delete", defaultValue: "The folder %@ and all its files will be deleted from disk. This cannot be undone.", arguments: [machine.entry.bundleURL.lastPathComponent])
                 : AppLocalization.format("library.remove.confirm_unlist", defaultValue: "The VM will disappear from the list. Its folder %@ will stay on disk and can be opened again.", arguments: [machine.entry.bundleURL.lastPathComponent]))
                .font(.caption)
                .foregroundColor(.secondary)
            if let failure {
                Text(AppLocalization.format("library.remove.error", defaultValue: "Could not remove: %@.", arguments: [failure.text]))
                    .font(.caption).foregroundColor(.red).textSelection(.enabled)
                Text(failure.hint).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                if let details = failure.details {
                    Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                }
            }
            HStack {
                Spacer()
                Button(AppLocalization.string("Отмена", defaultValue: "Cancel"), role: .cancel) { model.pendingDelete = nil }.keyboardShortcut(.cancelAction)
                Button(deleteFiles
                       ? AppLocalization.string("Удалить с диска", defaultValue: "Delete from Disk")
                       : AppLocalization.string("Убрать из списка", defaultValue: "Remove from List"), role: .destructive) { confirm() }
                    .disabled(!machine.allows(.delete))
            }
        }
        .padding(20)
        .frame(width: 440)
    }

    private func confirm() {
        do {
            try model.delete(machine, deleteFiles: deleteFiles)
        } catch {
            failure = LibraryFailure(error)
        }
    }
}
