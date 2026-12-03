import AppKit
import ODShared
import SwiftUI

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
                        Text("Ваши VM")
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
                            DisclosureGroup("Подробности") {
                                Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                            }
                            .font(.caption)
                        }
                    }
                    Spacer()
                    Button("Скрыть") { model.dismissBanner() }.buttonStyle(.link)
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
                    Button("Скрыть") { model.dismissMemoryBanner() }.buttonStyle(.link)
                }
                .padding(14)
                .background(Color.yellow.opacity(0.2), in: RoundedRectangle(cornerRadius: 8))
                .accessibilityIdentifier("memory-pressure-banner")
            }
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Text("Недавние VM")
                            .font(.system(size: 18, weight: .semibold))
                        Spacer()
                        Button("Обновить") { model.refresh() }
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
                                            hasIdentityConflict: model.conflictingIDs.contains(machine.id))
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
                DisclosureGroup("О приложении и диагностике") {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("Open Desktop · собственный движок x86-64 для Apple Silicon")
                        Text(vmhostDescription).textSelection(.enabled)
                        Text("Состояние VM поступает от VMHost; окно показывает полученные кадры.")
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
        .sheet(item: $model.pendingDelete) { machine in
            DeleteMachineSheet(machine: machine, model: model)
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
                    Text(title).font(.system(size: 15, weight: .semibold))
                    Text(subtitle).font(.caption).foregroundColor(.secondary)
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
        let state = model.vmhost.isExecutable ? "найден" : "не найден"
        return "VMHost (\(origin), \(state)): \(model.vmhost.url.path)"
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

    var body: some View {
        Button { machine?.start() } label: { Label("Запустить", systemImage: "play.fill") }
            .disabled(!(machine?.allows(.start) ?? false))
        Button { machine?.pause() } label: { Label("Приостановить", systemImage: "pause.fill") }
            .disabled(!(machine?.allows(.pause) ?? false))
        Button { machine?.resume() } label: { Label("Продолжить", systemImage: "playpause.fill") }
            .disabled(!(machine?.allows(.resume) ?? false))
        Button { machine?.stop() } label: { Label("Остановить", systemImage: "stop.fill") }
            .disabled(!(machine?.allows(.stop) ?? false))
        Button { machine?.abort() } label: { Label("Прервать запуск", systemImage: "xmark.circle") }
            .help("Завершить процесс VMHost, который не дошёл до состояния «Запущена»")
            .disabled(!(machine?.allows(.abort) ?? false))
        if includeDelete {
            Divider()
            Button(role: .destructive) { model.pendingDelete = machine } label: { Label("Удалить VM…", systemImage: "trash") }
                .disabled(!(machine?.allows(.delete) ?? false))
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
            Button("Создать VM…") { tabs.activateWelcome(); model.presentingCreate = true }.keyboardShortcut("n")
            Button("Открыть…") {
                if model.presentOpenPanel(), let machine = model.selected { tabs.open(machine) }
            }.keyboardShortcut("o")
            Divider()
            MachineActionButtons(machine: windows.active?.machine ?? tabs.activeMachine ?? model.selected, model: model)
            Divider()
            // Control + Option + Command + G: the same chord captures here and releases inside the captured window (INPUT_TRANSPORT_V1.md 11).
            Button(windows.captureMenuTitle) { windows.toggleCapture() }
                .keyboardShortcut("g", modifiers: [.control, .option, .command])
                .disabled(!windows.canToggleCapture)
            Divider()
            // S11-12: on by default; a machine is paused (not stopped) before the sleep and resumed at the wake.
            Toggle("Приостанавливать VM при сне", isOn: $conditions.pauseOnSleep)
            Divider()
            Button("Обновить") { model.refresh() }.keyboardShortcut("r")
        }
    }
}

/// Menu "Вид" (S11-10): how the frame of the key machine window is drawn, and full screen.
struct DisplayViewCommands: Commands {
    @ObservedObject var windows: MachineWindowCenter

    var body: some Commands {
        CommandMenu("Вид") {
            ForEach(WindowScaling.allCases, id: \.self) { option in
                Toggle(option.menuTitle, isOn: Binding(
                    get: { windows.scaling == option },
                    set: { if $0 { windows.setScaling(option) } }))
                    .disabled(windows.active == nil)
            }
            Divider()
            Button("Во весь экран") { windows.toggleFullScreen() }
                .keyboardShortcut("f", modifiers: [.control, .command])
                .disabled(windows.active == nil)
        }
    }
}

extension LibraryModel {
    /// The one panel of "Открыть…" (the menu and the empty library): a machine directory `.odvm`.
    @discardableResult func presentOpenPanel() -> Bool {
        let panel = NSOpenPanel()
        panel.title = "Открыть VM"
        panel.message = "Выберите пакет VM (.odvm)"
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
            Text("Пока пусто").font(.headline)
            Text("Откройте существующую VM или создайте новую. Она появится здесь для быстрого доступа.")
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
            Text("Удалить VM «\(machine.displayName)»?").font(.headline)
            Text("Каталог: \(machine.entry.bundleURL.lastPathComponent)").font(.callout).textSelection(.enabled)
            Toggle("Удалить файлы с диска", isOn: $deleteFiles)
                .disabled(!canDeleteFiles)
            if !canDeleteFiles {
                Text(ErrorCatalog.entry(for: .removalUnsupportedDurability).explanation + " " + ErrorCatalog.entry(for: .removalUnsupportedDurability).action)
                    .font(.caption)
                    .foregroundColor(.orange)
            }
            Text(deleteFiles
                 ? "Каталог \(machine.entry.bundleURL.lastPathComponent) со всеми файлами будет удалён с диска. Это нельзя отменить."
                 : "VM исчезнет из списка. Каталог \(machine.entry.bundleURL.lastPathComponent) останется на диске, его можно открыть снова.")
                .font(.caption)
                .foregroundColor(.secondary)
            if let failure {
                Text("Не удалось удалить: \(failure.text).").font(.caption).foregroundColor(.red).textSelection(.enabled)
                Text(failure.hint).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                if let details = failure.details {
                    Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                }
            }
            HStack {
                Spacer()
                Button("Отмена", role: .cancel) { model.pendingDelete = nil }.keyboardShortcut(.cancelAction)
                Button(deleteFiles ? "Удалить с диска" : "Убрать из списка", role: .destructive) { confirm() }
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
