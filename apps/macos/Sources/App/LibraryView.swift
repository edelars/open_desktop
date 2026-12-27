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

    var body: some View {
        HomeLibraryView(model: model, tabs: tabs)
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
        .sheet(item: $model.pendingDuplicate) { machine in
            CreateMachineWizard(library: model, duplicating: machine) { model.pendingDuplicate = nil }
        }
        .sheet(item: $model.pendingUSBStorage) { machine in
            if let channel = machine.usbStorage {
                USBStorageSheet(machine: machine, channel: channel)
            } else {
                VStack(spacing: 12) {
                    Label(AppLocalization.string("sheet.usb.not_running", defaultValue: "Start Windows to connect storage."), systemImage: "externaldrive")
                        .multilineTextAlignment(.center)
                    Button(AppLocalization.string("usb.close", defaultValue: "Close")) { model.pendingUSBStorage = nil }
                        .keyboardShortcut(.cancelAction)
                }
                .padding(24)
                .frame(minWidth: 320, minHeight: 200)
            }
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
        .sheet(item: $model.infoMachine) { machine in
            MachineInfoSheet(machine: machine, hasIdentityConflict: model.conflictingIDs.contains(machine.id))
        }
        .alert(AppLocalization.string("home.banner_details", defaultValue: "Library details"), isPresented: $model.showBannerDetails) {
            Button(AppLocalization.string("Закрыть", defaultValue: "Close"), role: .cancel) { model.showBannerDetails = false }
        } message: {
            Text(model.bannerDetails ?? "")
        }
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
    var onlyApplicable = false
    var showSnapshots: ((MachineController) -> Void)?
    var showNetwork: ((MachineController) -> Void)?
    var showAdditionalDisks: ((MachineController) -> Void)?
    var showUSB: ((MachineController) -> Void)?
    var openMachine: ((MachineController) -> Void)?
    var showInfo: ((MachineController) -> Void)?
    var showDelete: ((MachineController) -> Void)?
    var showDuplicate: ((MachineController) -> Void)?
    var showVcpuEdit: ((MachineController) -> Void)?

    var body: some View {
        if !onlyApplicable || (machine?.allows(.start) ?? false) {
            Button {
                guard let machine else { return }
                openMachine?(machine)
                machine.start()
            } label: { Label(AppLocalization.string("Запустить", defaultValue: "Start"), systemImage: "play.fill") }
                .disabled(!(machine?.allows(.start) ?? false))
        }
        if !onlyApplicable || (machine?.allows(.pause) ?? false) {
            Button { machine?.pause() } label: { Label(AppLocalization.string("Приостановить", defaultValue: "Pause"), systemImage: "pause.fill") }
                .disabled(!(machine?.allows(.pause) ?? false))
        }
        if !onlyApplicable || (machine?.allows(.resume) ?? false) {
            Button {
                guard let machine else { return }
                openMachine?(machine)
                machine.resume()
            } label: { Label(AppLocalization.string("Продолжить", defaultValue: "Resume"), systemImage: "playpause.fill") }
                .disabled(!(machine?.allows(.resume) ?? false))
        }
        if !onlyApplicable || (machine?.allows(.stop) ?? false) {
            Button { if let machine { model.confirmStop(machine) } } label: { Label(AppLocalization.string("Остановить", defaultValue: "Stop"), systemImage: "stop.fill") }
                .disabled(!(machine?.allows(.stop) ?? false))
        }
        if !onlyApplicable || (machine?.allows(.abort) ?? false) {
            Button { machine?.abort() } label: { Label(AppLocalization.string("Прервать запуск", defaultValue: "Abort launch"), systemImage: "xmark.circle") }
                .help(AppLocalization.string("Завершить процесс VMHost, который не дошёл до состояния «Запущена»",
                                             defaultValue: "Terminate the VMHost process if it never reaches the Running state"))
                .disabled(!(machine?.allows(.abort) ?? false))
        }
        if let machine, machine.config?.machineProfile == .windowsX64 {
            if !onlyApplicable || ((machine.runState == .running || machine.runState == .paused) && machine.usbStorage != nil) {
                Divider()
                Button {
                    if let showUSB { showUSB(machine) } else { model.pendingUSBStorage = machine }
                } label: { Label(AppLocalization.string("usb.menu", defaultValue: "USB storage…"), systemImage: "externaldrive") }
                    .disabled((machine.runState != .running && machine.runState != .paused) || machine.usbStorage == nil)
                    .help(AppLocalization.string("usb.running", defaultValue: "Available while interactive Windows is running."))
            }
            if !onlyApplicable || machine.allowsSnapshots {
                Button {
                    if let showSnapshots { showSnapshots(machine) } else { model.pendingSnapshots = machine }
                } label: {
                    Label(AppLocalization.string("snapshot.title", defaultValue: "Snapshots…"), systemImage: "camera")
                }
                .disabled(!machine.allowsSnapshots)
                .help(AppLocalization.string("snapshot.stopped", defaultValue: "Available when the Windows machine is stopped and no operation is in progress."))
            }
            if onlyApplicable && machine.allowsVcpuCountEdit {
                Button {
                    if let showVcpuEdit { showVcpuEdit(machine) } else { model.pendingVcpuEdit = machine }
                } label: {
                    Label(AppLocalization.string("home.settings", defaultValue: "Settings"), systemImage: "gearshape")
                }
            }
            if !onlyApplicable || machine.allowsVcpuCountEdit {
                Button {
                    if let showNetwork { showNetwork(machine) } else { model.pendingNetworkEdit = machine }
                } label: {
                    Label(AppLocalization.string("network.title", defaultValue: "Network…"), systemImage: "network")
                }
                .disabled(!machine.allowsVcpuCountEdit)
                .help(AppLocalization.string("network.stopped", defaultValue: "Stop the Windows machine before changing its network."))
            }
            if !onlyApplicable || machine.allowsVcpuCountEdit {
                Button {
                    if let showAdditionalDisks { showAdditionalDisks(machine) } else { model.pendingAdditionalDisks = machine }
                } label: {
                    Label(AppLocalization.string("disks.menu", defaultValue: "NVMe disks…"), systemImage: "internaldrive")
                }
                .disabled(!machine.allowsVcpuCountEdit)
                .help(AppLocalization.string("disks.stopped", defaultValue: "Stop the Windows machine before changing disks."))
            }
            if !onlyApplicable {
                Button { if let showVcpuEdit { showVcpuEdit(machine) } else { model.pendingVcpuEdit = machine } } label: {
                    Label(AppLocalization.string("machine.cpu-count-edit", defaultValue: "Change CPU cores…"), systemImage: "cpu")
                }
                .disabled(!machine.allowsVcpuCountEdit)
            }
        }
        if let machine {
            Divider()
            Button { if let showInfo { showInfo(machine) } else { model.infoMachine = machine } } label: {
                Label(AppLocalization.string("home.machine_info", defaultValue: "Machine information"), systemImage: "info.circle")
            }
        }
        if includeDelete && (!onlyApplicable || (machine?.allows(.delete) ?? false)) {
            Divider()
            if let machine, machine.canDuplicate {
                Button {
                    if let showDuplicate { showDuplicate(machine) } else { model.pendingDuplicate = machine }
                } label: {
                    Label(AppLocalization.string("home.duplicate", defaultValue: "Duplicate…"), systemImage: "plus.square.on.square")
                }
                Divider()
            }
            Button(role: .destructive) { if let machine { if let showDelete { showDelete(machine) } else { model.pendingDelete = machine } } } label: {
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
            Text("\(AppLocalization.string("home.settings", defaultValue: "Settings")) — \(machine.displayName)").font(.title3).bold()
            Text(AppLocalization.string("machine.cpu-count-title", defaultValue: "CPU cores")).font(.headline)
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
            failure = String(describing: error)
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
            }, openMachine: { machine in
                tabs.open(machine)
            }, showInfo: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.infoMachine = machine }
            }, showDelete: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingDelete = machine }
            }, showDuplicate: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingDuplicate = machine }
            }, showVcpuEdit: { machine in
                tabs.activateWelcome()
                DispatchQueue.main.async { model.pendingVcpuEdit = machine }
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
    /// One native confirmation path for Home, machine titlebars, context menus, and the VM menu.
    /// Recheck the same observed lifecycle state at confirmation and repeat the prompt if a new writable USB device appeared.
    func confirmStop(_ machine: MachineController) {
        guard machine.allows(.stop) else { return }
        let expectedProcessID = machine.processID
        let expectedState = machine.runState
        let warnedChannel = machine.usbStorage
        let warnedWritableName = warnedChannel?.writable == true ? warnedChannel?.deviceName : nil
        let warnedAttachmentIdentity = warnedChannel?.writable == true ? warnedChannel?.attachmentIdentity : nil
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = AppLocalization.format("home.stop_title", defaultValue: "Stop %@?", arguments: [machine.displayName])
        let base = AppLocalization.string(
            "home.stop_warning",
            defaultValue: "The machine will stop immediately. Guest state is not saved, so unsaved work can be lost. Shut down from inside the guest when possible.")
        let writable = warnedWritableName.map { name in
            AppLocalization.format("home.usb_stop_warning", defaultValue: "%@ is connected with write access. Stopping the machine can lose pending writes.", arguments: [name])
        }
        alert.informativeText = ([base, writable].compactMap { $0 }).joined(separator: "\n\n")
        alert.addButton(withTitle: AppLocalization.string("home.confirm_stop", defaultValue: "Stop machine"))
        alert.addButton(withTitle: AppLocalization.string("Отмена", defaultValue: "Cancel"))
        let answer: (NSApplication.ModalResponse) -> Void = { [weak machine] response in
            guard response == .alertFirstButtonReturn, let machine,
                  machine.runState == expectedState, machine.processID == expectedProcessID,
                  machine.allows(.stop) else { return }
            let channel = machine.usbStorage
            let currentWritableName = channel?.writable == true ? channel?.deviceName : nil
            let currentAttachmentIdentity = channel?.writable == true ? channel?.attachmentIdentity : nil
            if currentWritableName != nil && (currentWritableName != warnedWritableName || channel !== warnedChannel || currentAttachmentIdentity != warnedAttachmentIdentity) {
                self.confirmStop(machine)
                return
            }
            machine.stop()
        }
        if let window = NSApp.keyWindow ?? NSApp.mainWindow {
            alert.beginSheetModal(for: window, completionHandler: answer)
        } else {
            answer(alert.runModal())
        }
    }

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
