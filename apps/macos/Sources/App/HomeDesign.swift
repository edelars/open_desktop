import AppKit
import SwiftUI
import ODShared
import ODLocalization

private enum WindowsPreviewAsset {
    static let image: NSImage? = AppLocalization.resourceURL(named: "windows-bloom", extension: "jpg").flatMap(NSImage.init(contentsOf:))
}

/// Shared colors and sizing for the Home window. Colors resolve against the current AppKit appearance and
/// increase edge contrast when the user has enabled the accessibility contrast setting.
enum DesktopStyle {
    static let titlebarControlHeight: CGFloat = 28

    private static func color(light: NSColor, dark: NSColor, highContrast: Bool = false) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            var value = isDark ? dark : light
            if highContrast && NSWorkspace.shared.accessibilityDisplayShouldIncreaseContrast {
                value = isDark ? .white : .black
            }
            return value
        })
    }

    static let background = color(light: NSColor(srgbRed: 0.97, green: 0.97, blue: 0.98, alpha: 1), dark: NSColor(srgbRed: 17/255, green: 19/255, blue: 24/255, alpha: 1))
    static let sidebar = color(light: NSColor(srgbRed: 0.94, green: 0.95, blue: 0.97, alpha: 1), dark: NSColor(srgbRed: 25/255, green: 28/255, blue: 34/255, alpha: 1))
    static let toolbar = color(light: NSColor(srgbRed: 0.98, green: 0.98, blue: 0.99, alpha: 1), dark: NSColor(srgbRed: 29/255, green: 32/255, blue: 39/255, alpha: 1))
    static let surface = color(light: .white, dark: NSColor(srgbRed: 27/255, green: 31/255, blue: 38/255, alpha: 1))
    static let button = color(light: NSColor(srgbRed: 0.91, green: 0.93, blue: 0.96, alpha: 1), dark: NSColor(srgbRed: 40/255, green: 45/255, blue: 54/255, alpha: 1))
    static let line = color(light: NSColor(srgbRed: 0.77, green: 0.80, blue: 0.85, alpha: 1), dark: NSColor(srgbRed: 45/255, green: 49/255, blue: 58/255, alpha: 1), highContrast: true)
    static let text = color(light: NSColor(srgbRed: 0.09, green: 0.12, blue: 0.17, alpha: 1), dark: NSColor(srgbRed: 246/255, green: 247/255, blue: 251/255, alpha: 1), highContrast: true)
    static let secondary = color(light: NSColor(srgbRed: 0.34, green: 0.38, blue: 0.44, alpha: 1), dark: NSColor(srgbRed: 177/255, green: 185/255, blue: 200/255, alpha: 1), highContrast: true)
    static let blue = color(light: NSColor(srgbRed: 0.10, green: 0.34, blue: 0.78, alpha: 1), dark: NSColor(srgbRed: 33/255, green: 103/255, blue: 221/255, alpha: 1))
    static let bright = color(light: NSColor(srgbRed: 0.10, green: 0.34, blue: 0.78, alpha: 1), dark: NSColor(srgbRed: 128/255, green: 180/255, blue: 255/255, alpha: 1))
    static let selection = color(light: NSColor(srgbRed: 0.84, green: 0.89, blue: 0.97, alpha: 1), dark: NSColor(srgbRed: 33/255, green: 57/255, blue: 89/255, alpha: 1))
    static let running = color(light: NSColor(srgbRed: 0.12, green: 0.48, blue: 0.32, alpha: 1), dark: NSColor(srgbRed: 81/255, green: 216/255, blue: 155/255, alpha: 1))
    static let paused = color(light: NSColor(srgbRed: 0.61, green: 0.36, blue: 0.06, alpha: 1), dark: NSColor(srgbRed: 244/255, green: 184/255, blue: 87/255, alpha: 1))
    static let destructive = color(light: NSColor(srgbRed: 0.72, green: 0.18, blue: 0.2, alpha: 1), dark: NSColor(srgbRed: 255/255, green: 137/255, blue: 141/255, alpha: 1))
    static let radius: CGFloat = 12
    static let buttonRadius: CGFloat = 8
    static let gap: CGFloat = 16
}

private extension View {
    func toolbarControl(width: CGFloat, height: CGFloat) -> some View {
        frame(width: width, height: height)
            .contentShape(Rectangle())
            .background(DesktopStyle.button, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
    }
}

enum HomeMachineFilter: String, CaseIterable, Identifiable {
    case all, running, paused, starting, stopping, stopped, failed
    var id: String { rawValue }

    func includes(_ machine: MachineController) -> Bool {
        includes(machine.runState)
    }

    func includes(_ state: MachineRunState) -> Bool {
        switch self {
        case .all: return true
        case .running: return state == .running
        case .paused: return state == .paused
        case .starting: return state == .starting
        case .stopping: return state == .shuttingDown
        case .failed: return state == .failed
        case .stopped: return state == .stopped
        }
    }

    var title: String {
        let key: String
        let fallback: String
        switch self {
        case .all: key = "home.filter.all"; fallback = "All machines"
        case .running: key = "home.filter.running"; fallback = "Running"
        case .paused: key = "home.filter.paused"; fallback = "Paused"
        case .starting: key = "home.filter.starting"; fallback = "Starting"
        case .stopping: key = "home.filter.stopping"; fallback = "Stopping"
        case .failed: key = "home.filter.failed"; fallback = "Failed"
        case .stopped: key = "home.filter.stopped"; fallback = "Stopped"
        }
        return AppLocalization.string(key, defaultValue: fallback)
    }
}

struct MachineStatusBadge: View {
    let state: MachineRunState

    var body: some View {
        HStack(spacing: 6) {
            Circle().fill(tint).frame(width: 7, height: 7).accessibilityHidden(true)
            Text(label).font(.caption.weight(.semibold))
        }
        .foregroundStyle(tint)
        .padding(.horizontal, 10).padding(.vertical, 5)
        .background(tint.opacity(0.12), in: Capsule())
        .accessibilityLabel(label)
        .accessibilityIdentifier("machine-state")
    }

    private var label: String {
        switch state {
        case .running: return AppLocalization.string("home.state.running", defaultValue: "Running")
        case .paused: return AppLocalization.string("home.state.paused", defaultValue: "Paused")
        case .starting: return AppLocalization.string("home.state.starting", defaultValue: "Starting")
        case .shuttingDown: return AppLocalization.string("home.state.stopping", defaultValue: "Stopping")
        case .failed: return AppLocalization.string("home.state.failed", defaultValue: "Failed")
        case .stopped: return AppLocalization.string("home.state.stopped", defaultValue: "Stopped")
        }
    }

    private var tint: Color {
        switch state {
        case .running: return DesktopStyle.running
        case .paused: return DesktopStyle.paused
        case .starting, .shuttingDown: return DesktopStyle.blue
        case .failed: return DesktopStyle.destructive
        case .stopped: return DesktopStyle.secondary
        }
    }
}

/// The titlebar toolbar shared by Home and machine tabs. Starting or resuming always opens the machine through the tab workspace.
struct MachineToolbar: View {
    let machine: MachineController?
    @ObservedObject var library: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    var controlHeight: CGFloat? = nil

    private var primaryControlHeight: CGFloat { controlHeight ?? 40 }
    private var secondaryControlHeight: CGFloat { controlHeight ?? 36 }

    var body: some View {
        HStack(spacing: 8) {
            if let machine {
                Circle().fill(statusTint(machine.runState)).frame(width: 7, height: 7).accessibilityHidden(true)
                Button {
                    if machine.allows(.start) { tabs.open(machine); machine.start() }
                    else if machine.allows(.resume) { tabs.open(machine); machine.resume() }
                    else if machine.allows(.pause) { machine.pause() }
                } label: {
                    Image(systemName: machine.runState == .running ? "pause.fill" : "play.fill")
                        .toolbarControl(width: 40, height: primaryControlHeight)
                }
                .buttonStyle(.plain)
                .foregroundStyle(machine.runState == .running ? DesktopStyle.paused : DesktopStyle.running)
                .disabled(!(machine.allows(.start) || machine.allows(.resume) || machine.allows(.pause)))
                .help(machine.runState == .running
                    ? AppLocalization.string("home.pause", defaultValue: "Pause")
                    : machine.runState == .paused
                        ? AppLocalization.string("home.resume", defaultValue: "Resume")
                        : AppLocalization.string("home.start", defaultValue: "Start"))
                .accessibilityLabel(machine.runState == .running
                    ? AppLocalization.string("home.pause", defaultValue: "Pause")
                    : machine.runState == .paused
                        ? AppLocalization.string("home.resume", defaultValue: "Resume")
                        : AppLocalization.string("home.start", defaultValue: "Start"))

                Button { library.confirmStop(machine) } label: {
                    Image(systemName: "stop.fill")
                        .foregroundStyle(DesktopStyle.destructive)
                        .toolbarControl(width: 40, height: primaryControlHeight)
                }
                .buttonStyle(.plain)
                .disabled(!machine.allows(.stop))
                .help(AppLocalization.string("home.stop", defaultValue: "Stop machine…"))
                .accessibilityLabel(AppLocalization.string("home.stop", defaultValue: "Stop machine…"))

                if machine.config?.machineProfile == .windowsX64 {
                    USBToolbarButton(machine: machine, channel: machine.usbStorage, library: library, tabs: tabs,
                                     controlHeight: secondaryControlHeight)
                }
                if let transfer = machine.fileTransferText {
                    Menu {
                        Text(transfer)
                        if machine.fileTransferCanCancel {
                            Button(role: .destructive) { machine.cancelFileTransfer() } label: {
                                Label(AppLocalization.string("home.transfer.cancel", defaultValue: "Cancel file transfer"), systemImage: "xmark.circle")
                            }
                        }
                    } label: {
                        Image(systemName: "arrow.up.doc")
                            .toolbarControl(width: 36, height: secondaryControlHeight)
                    }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                    .help(transfer).accessibilityLabel(transfer)
                }
                Menu {
                    MachineActionButtons(machine: machine, model: library, includeDelete: true, onlyApplicable: true,
                                         showSnapshots: presentHomeSheet { library.pendingSnapshots = $0 },
                                         showNetwork: presentHomeSheet { library.pendingNetworkEdit = $0 },
                                         showAdditionalDisks: presentHomeSheet { library.pendingAdditionalDisks = $0 },
                                         showUSB: presentHomeSheet { library.pendingUSBStorage = $0 },
                                         openMachine: { machine in tabs.open(machine) },
                                         showInfo: presentHomeSheet { library.infoMachine = $0 },
                                         showDelete: presentHomeSheet { library.pendingDelete = $0 },
                                         showDuplicate: presentHomeSheet { library.pendingDuplicate = $0 },
                                         showVcpuEdit: presentHomeSheet { library.pendingVcpuEdit = $0 })
                    Button {
                        tabs.activateWelcome()
                    } label: {
                        Label(AppLocalization.string("home.back", defaultValue: "Back to Home"), systemImage: "square.grid.2x2")
                    }
                } label: {
                    Image(systemName: "ellipsis")
                        .toolbarControl(width: 36, height: secondaryControlHeight)
                }
                .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden)
                .help(AppLocalization.string("home.more", defaultValue: "More actions"))
                .accessibilityLabel(AppLocalization.string("home.more", defaultValue: "More actions"))
            } else {
                Button { _ = library.presentOpenPanel() } label: {
                    Image(systemName: "folder")
                        .toolbarControl(width: 36, height: secondaryControlHeight)
                }
                .buttonStyle(.plain)
                .help(AppLocalization.string("home.open", defaultValue: "Open machine"))
                .accessibilityLabel(AppLocalization.string("home.open", defaultValue: "Open machine"))
                Button { library.presentingCreate = true } label: {
                    Image(systemName: "plus.rectangle.on.rectangle")
                        .toolbarControl(width: 36, height: secondaryControlHeight)
                }
                .buttonStyle(.plain)
                .help(AppLocalization.string("home.create", defaultValue: "Create machine"))
                .accessibilityLabel(AppLocalization.string("home.create", defaultValue: "Create machine"))
            }
        }
        .fixedSize(horizontal: true, vertical: true)
    }

    private func statusTint(_ state: MachineRunState) -> Color {
        switch state {
        case .running: return DesktopStyle.running
        case .paused: return DesktopStyle.paused
        case .starting, .shuttingDown: return DesktopStyle.blue
        case .failed: return DesktopStyle.destructive
        case .stopped: return DesktopStyle.secondary
        }
    }

    private func presentHomeSheet(_ set: @escaping (MachineController) -> Void) -> (MachineController) -> Void {
        { machine in
            tabs.activateWelcome()
            DispatchQueue.main.async { set(machine) }
        }
    }
}

private struct USBToolbarButton: View {
    @ObservedObject var machine: MachineController
    let channel: USBStorageChannel?
    @ObservedObject var library: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    let controlHeight: CGFloat

    @ViewBuilder
    var body: some View {
        if let channel {
            USBAttachedToolbarButton(machine: machine, channel: channel, library: library, tabs: tabs,
                                     controlHeight: controlHeight)
        } else {
            Button {} label: {
                Image(systemName: "externaldrive")
                    .toolbarControl(width: 36, height: controlHeight)
            }
            .buttonStyle(.plain)
            .foregroundStyle(DesktopStyle.secondary)
            .disabled(true)
            .help(AppLocalization.string("usb.menu", defaultValue: "USB storage…"))
            .accessibilityLabel(AppLocalization.string("usb.menu", defaultValue: "USB storage…"))
        }
    }
}

private struct USBAttachedToolbarButton: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var channel: USBStorageChannel
    @ObservedObject var library: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    let controlHeight: CGFloat

    var body: some View {
        Button {
            tabs.activateWelcome()
            DispatchQueue.main.async { library.pendingUSBStorage = machine }
        } label: {
            Image(systemName: channel.writable ? "externaldrive.badge.exclamationmark" : channel.state == .attached ? "externaldrive.badge.checkmark" : "externaldrive")
                .toolbarControl(width: 36, height: controlHeight)
        }
        .buttonStyle(.plain)
        .foregroundStyle(channel.writable ? DesktopStyle.paused : DesktopStyle.text)
        .disabled((machine.runState != .running && machine.runState != .paused) || channel.state == .failed)
        .help(channel.writable
            ? AppLocalization.format("home.usb.writable", defaultValue: "USB storage: %@, read and write", arguments: [channel.deviceName ?? ""])
            : channel.state == .attached
                ? AppLocalization.format("home.usb.readonly", defaultValue: "USB storage: %@, read-only", arguments: [channel.deviceName ?? ""])
                : AppLocalization.string("usb.menu", defaultValue: "USB storage…"))
        .accessibilityLabel(channel.writable
            ? AppLocalization.format("home.usb.writable", defaultValue: "USB storage: %@, read and write", arguments: [channel.deviceName ?? ""])
            : channel.state == .attached
                ? AppLocalization.format("home.usb.readonly", defaultValue: "USB storage: %@, read-only", arguments: [channel.deviceName ?? ""])
                : AppLocalization.string("usb.menu", defaultValue: "USB storage…"))
    }
}

struct MachineOverview: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var library: LibraryModel
    @ObservedObject var tabs: MachineTabWorkspace
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var installationExpanded = false

    var body: some View {
        GeometryReader { geometry in
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    header
                    VStack(spacing: 0) {
                        preview(height: previewHeight(in: geometry.size))
                        if machine.installStatus != nil { installationStatus }
                    }
                    configuration(columns: geometry.size.width >= 760 ? 4 : 2)
                    if machine.notice != nil || library.conflictingIDs.contains(machine.id) || machine.logNote != nil || machine.lastQueryText != nil || configIssue != nil || machine.fileTransferText != nil {
                        operationalNotices
                    }
                }
                .frame(maxWidth: 1000, alignment: .leading)
                .padding(28)
                .frame(maxWidth: .infinity, alignment: .top)
            }
            .background(DesktopStyle.background)
        }
        .accessibilityIdentifier("home-machine-overview")
    }

    private var header: some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .center, spacing: 12) {
                identity
                Spacer(minLength: 10)
                overviewActions
            }
            HStack(alignment: .center) {
                identity
                Spacer(minLength: 8)
                MachineToolbar(machine: machine, library: library, tabs: tabs)
            }
        }
        .padding(.bottom, 2)
    }

    private var identity: some View {
        VStack(alignment: .leading, spacing: 7) {
            Text(machine.displayName).font(.largeTitle.weight(.semibold)).foregroundStyle(DesktopStyle.text).lineLimit(1).truncationMode(.middle).frame(maxWidth: .infinity, alignment: .leading)
            HStack(spacing: 9) {
                MachineStatusBadge(state: machine.runState)
                if let config = machine.config {
                    Text(MachinePresentation.profileText(config.machineProfile)).foregroundStyle(DesktopStyle.secondary).lineLimit(1)
                }
            }.font(.callout)
        }
    }

    private var overviewActions: some View {
        HStack(spacing: 8) {
            if machine.allows(.pause) {
                Button { machine.pause() } label: { Label(AppLocalization.string("home.pause", defaultValue: "Pause"), systemImage: "pause.fill") }
                    .disabled(!machine.allows(.pause))
            } else if machine.allows(.start) || machine.allows(.resume) {
                Button {
                    tabs.open(machine)
                    if machine.allows(.start) { machine.start() }
                    else if machine.allows(.resume) { machine.resume() }
                } label: {
                    Label(machine.runState == .paused ? AppLocalization.string("home.resume", defaultValue: "Resume") : AppLocalization.string("home.start", defaultValue: "Start"), systemImage: "play.fill")
                }
                .buttonStyle(.borderedProminent).tint(DesktopStyle.blue)
            }
            if machine.allows(.stop) {
                Button { library.confirmStop(machine) } label: { Label(AppLocalization.string("home.stop", defaultValue: "Stop"), systemImage: "stop.fill") }
                    .foregroundStyle(DesktopStyle.destructive)
            }
            if machine.config?.machineProfile == .windowsX64 {
                Button { requestHomeSheet { library.pendingSnapshots = $0 } } label: { Label(AppLocalization.string("snapshot.title", defaultValue: "Snapshots"), systemImage: "camera") }
                    .disabled(!machine.allowsSnapshots)
                Button { requestHomeSheet { library.pendingVcpuEdit = $0 } } label: { Label(AppLocalization.string("home.settings", defaultValue: "Settings"), systemImage: "gearshape") }
                    .disabled(!machine.allowsVcpuCountEdit)
            } else {
                Button { requestHomeSheet { library.infoMachine = $0 } } label: { Label(AppLocalization.string("home.settings", defaultValue: "Settings"), systemImage: "gearshape") }
            }
            Menu {
                MachineActionButtons(machine: machine, model: library, onlyApplicable: true,
                                     showSnapshots: presentHomeSheet { library.pendingSnapshots = $0 },
                                     showNetwork: presentHomeSheet { library.pendingNetworkEdit = $0 },
                                     showAdditionalDisks: presentHomeSheet { library.pendingAdditionalDisks = $0 },
                                     showUSB: presentHomeSheet { library.pendingUSBStorage = $0 },
                                     openMachine: { tabs.open($0) },
                                     showInfo: presentHomeSheet { library.infoMachine = $0 },
                                     showDelete: presentHomeSheet { library.pendingDelete = $0 },
                                     showDuplicate: presentHomeSheet { library.pendingDuplicate = $0 },
                                     showVcpuEdit: presentHomeSheet { library.pendingVcpuEdit = $0 })
                Button { tabs.activateWelcome() } label: { Label(AppLocalization.string("home.back", defaultValue: "Back to Home"), systemImage: "square.grid.2x2") }
            } label: { Image(systemName: "ellipsis").frame(width: 32, height: 28) }
                .menuIndicator(.hidden)
                .help(AppLocalization.string("home.more", defaultValue: "More actions"))
                .accessibilityLabel(AppLocalization.string("home.more", defaultValue: "More actions"))
            .fixedSize(horizontal: true, vertical: true)
        }
        .buttonStyle(.bordered)
        .controlSize(.regular)
        .frame(minHeight: 40)
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func preview(height: CGFloat) -> some View {
        if machine.runState == .running || machine.runState == .paused {
            ZStack(alignment: .bottomTrailing) {
                MachineDisplayPreview(machine: machine, tabs: tabs)
                    .frame(maxWidth: .infinity)
                    .frame(height: height)
                    .clipped()
                    .clipShape(RoundedRectangle(cornerRadius: DesktopStyle.radius))
                Button { tabs.open(machine) } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right")
                        .frame(width: 34, height: 34)
                }
                .buttonStyle(.borderedProminent)
                .tint(.black.opacity(0.55))
                .help(AppLocalization.string("home.expand_preview", defaultValue: "Open display in a tab"))
                .accessibilityLabel(AppLocalization.string("home.expand_preview", defaultValue: "Open display in a tab"))
                .padding(12)
            }
        } else {
            ZStack {
                Group {
                    if machine.config?.machineProfile == .windowsX64, let image = WindowsPreviewAsset.image {
                        Image(nsImage: image).resizable().scaledToFill()
                    } else {
                        DesktopStyle.selection
                    }
                }
                .frame(maxWidth: .infinity).frame(height: height).clipped()
                LinearGradient(colors: [.clear, .black.opacity(0.58)], startPoint: .center, endPoint: .bottom)
                Button {
                    tabs.open(machine)
                    if machine.allows(.start) { machine.start() }
                    else if machine.allows(.resume) { machine.resume() }
                } label: {
                    Image(systemName: "play.fill")
                        .font(.system(size: 24, weight: .bold))
                        .foregroundStyle(.white)
                        .frame(width: 72, height: 72)
                        .background(.black.opacity(0.55), in: Circle())
                        .overlay(Circle().stroke(.white.opacity(0.4), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .disabled(!machine.allows(.start) && !machine.allows(.resume))
                .help(AppLocalization.string("home.start", defaultValue: "Start machine"))
                .accessibilityLabel(AppLocalization.string("home.start", defaultValue: "Start machine"))
                VStack {
                    Spacer()
                    HStack(alignment: .bottom) {
                      VStack(alignment: .leading, spacing: 4) {
                        if machine.config?.machineProfile == .windowsX64 {
                            Text(AppLocalization.string("home.windows_illustration", defaultValue: "Windows 11 · illustration"))
                                .font(.caption.weight(.semibold)).foregroundStyle(.white.opacity(0.92))
                        }
                        Label(machine.config.map { MachinePresentation.profileText($0.machineProfile) } ?? AppLocalization.string("home.machine", defaultValue: "Machine"), systemImage: "display")
                            .font(.caption).foregroundStyle(.white.opacity(0.84))
                    }
                      Spacer()
                    }
                    .padding(18)
                }
                Button { tabs.open(machine) } label: {
                    Image(systemName: "arrow.up.left.and.arrow.down.right").frame(width: 34, height: 34)
                }
                .buttonStyle(.borderedProminent).tint(.black.opacity(0.55))
                .help(AppLocalization.string("home.expand_preview", defaultValue: "Open display in a tab"))
                .accessibilityLabel(AppLocalization.string("home.expand_preview", defaultValue: "Open display in a tab"))
                .padding(12)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
            }
            .frame(height: height)
            .background(DesktopStyle.button)
            .clipShape(RoundedRectangle(cornerRadius: DesktopStyle.radius))
            .overlay(RoundedRectangle(cornerRadius: DesktopStyle.radius).stroke(DesktopStyle.line, lineWidth: 1))
            .animation(reduceMotion ? nil : .easeInOut(duration: 0.2), value: machine.runState)
        }
    }

    private var installationStatus: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) { installationExpanded.toggle() } } label: {
                HStack(spacing: 10) {
                    Image(systemName: "clock.badge.exclamationmark").foregroundStyle(DesktopStyle.blue)
                    Text(machine.installStatus?.text ?? AppLocalization.string("home.installation", defaultValue: "Installation"))
                        .font(.callout.weight(.medium)).foregroundStyle(DesktopStyle.text)
                    Spacer()
                    Text(AppLocalization.string("home.details", defaultValue: "Details")).font(.caption.weight(.medium)).foregroundStyle(DesktopStyle.blue)
                    Image(systemName: installationExpanded ? "chevron.down" : "chevron.right").font(.caption).foregroundStyle(DesktopStyle.secondary)
                }
                .padding(14).contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(installationExpanded ? AppLocalization.string("home.expanded", defaultValue: "Expanded") : AppLocalization.string("home.collapsed", defaultValue: "Collapsed"))
            if installationExpanded {
                VStack(alignment: .leading, spacing: 10) {
                    Text(machine.installStatus?.text ?? "").font(.callout).foregroundStyle(DesktopStyle.text)
                        .accessibilityIdentifier("machine-install-status")
                    if machine.installStatus == .manualInstalling {
                        Text(AppLocalization.string("install.manual-stop-warning", defaultValue: "Stopping the machine is the same as cutting the power. Shut Windows down from its own Start menu when you can."))
                            .font(.caption).foregroundStyle(DesktopStyle.secondary)
                        Text(AppLocalization.string("install.manual-latency-hint", defaultValue: "The machine may answer the keyboard and mouse with a delay: wait for the screen to change before pressing again."))
                            .font(.caption).foregroundStyle(DesktopStyle.secondary)
                    }
                    HStack(spacing: 8) {
                        if machine.canRetryInstall {
                            Button(machine.installStatus == .manualInstalling
                                ? AppLocalization.string("install.restart-button", defaultValue: "Start Over…")
                                : AppLocalization.string("install.retry-button", defaultValue: "Repeat Installation…")) { requestHomeSheet { library.pendingInstallRetry = $0 } }
                                .accessibilityIdentifier("machine-retry-install")
                        }
                        if machine.canFinishManualInstall {
                            Button(AppLocalization.string("install.finish-manual", defaultValue: "Finish Installation")) { requestHomeSheet { library.pendingInstallFinish = $0 } }
                                .accessibilityIdentifier("machine-finish-install")
                        }
                    }.buttonStyle(.bordered)
                }
                .padding(.horizontal, 14).padding(.bottom, 14)
                .transition(reduceMotion ? .identity : .opacity)
            }
        }
        .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
        .overlay(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius).stroke(DesktopStyle.line, lineWidth: 1))
    }

    private func configuration(columns: Int) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(AppLocalization.string("home.configuration", defaultValue: "Configuration"))
                    .font(.headline).foregroundStyle(DesktopStyle.text)
                Spacer()
                if machine.config?.machineProfile == .windowsX64 {
                    Button { requestHomeSheet { library.pendingUSBStorage = $0 } } label: {
                        Label(AppLocalization.string("usb.menu", defaultValue: "USB storage…"), systemImage: "externaldrive")
                    }
                    .disabled((machine.runState != .running && machine.runState != .paused) || machine.usbStorage == nil)
                    .help(AppLocalization.string("usb.running", defaultValue: "Available while interactive Windows is running."))
                }
            }
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 14), count: columns), alignment: .leading, spacing: 12) {
                if let config = machine.config {
                    spec("cpu", AppLocalization.string("home.processor", defaultValue: "Processor"), "\(config.vcpuCount) vCPU")
                    spec("memorychip", AppLocalization.string("home.memory", defaultValue: "Memory"), MachinePresentation.memoryText(mib: config.memoryMiB))
                    spec("internaldrive", AppLocalization.string("home.storage", defaultValue: "Storage"), storageSummary(config))
                    spec("network", AppLocalization.string("home.network", defaultValue: "Network"), config.network == .nat ? "NAT" : AppLocalization.string("home.disabled", defaultValue: "Disabled"))
                }
            }
            .padding(.vertical, 15)
            HStack(spacing: 8) {
                Image(systemName: "folder").foregroundStyle(DesktopStyle.secondary)
                Text(machine.entry.bundleURL.path).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                    .font(.caption).foregroundStyle(DesktopStyle.secondary)
                Spacer(minLength: 6)
                Button { showMachineInfo() } label: { Image(systemName: "info.circle") }
                    .help(AppLocalization.string("home.machine_info", defaultValue: "Machine information"))
                    .accessibilityLabel(AppLocalization.string("home.machine_info", defaultValue: "Machine information"))
            }
            .padding(.top, 12)
            .overlay(alignment: .top) { Rectangle().fill(DesktopStyle.line).frame(height: 1) }
        }
        .padding(16)
        .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.radius))
        .overlay(RoundedRectangle(cornerRadius: DesktopStyle.radius).stroke(DesktopStyle.line, lineWidth: 1))
    }

    private var operationalNotices: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let configIssue {
                Text(AppLocalization.string("machine.configuration_attention", defaultValue: "The machine configuration needs attention."))
                    .font(.callout.weight(.medium)).foregroundStyle(DesktopStyle.paused)
                DisclosureGroup(AppLocalization.string("home.details", defaultValue: "Details")) {
                    Text(configIssue).font(.caption2).foregroundStyle(DesktopStyle.secondary).textSelection(.enabled)
                }.font(.caption)
            }
            if library.conflictingIDs.contains(machine.id) {
                Label(AppLocalization.string("home.identity_conflict", defaultValue: "Another library entry has the same machine identity."), systemImage: "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(DesktopStyle.paused)
            }
            if let notice = machine.notice {
                Text(notice.text).font(.callout.weight(.medium)).foregroundStyle(DesktopStyle.destructive).textSelection(.enabled)
                    .accessibilityIdentifier("machine-notice")
                if let hint = notice.hint { Text(hint).font(.caption).foregroundStyle(DesktopStyle.secondary).textSelection(.enabled) }
                if let details = notice.details {
                    DisclosureGroup(AppLocalization.string("home.details", defaultValue: "Details")) {
                        Text(details).font(.caption2).foregroundStyle(DesktopStyle.secondary).textSelection(.enabled)
                    }.font(.caption)
                }
                ForEach(notice.actions, id: \.self) { action in
                    switch action {
                    case .restart:
                        Button(AppLocalization.string("Запустить снова", defaultValue: "Start Again")) { tabs.open(machine); machine.start() }
                            .disabled(!machine.allows(.start))
                    case .showLog:
                        Button(AppLocalization.string("Показать лог", defaultValue: "Show Log")) { machine.showLog() }
                    case .terminateProcess:
                        Button(AppLocalization.string("Завершить процесс", defaultValue: "Terminate Process")) { machine.terminateProcess() }
                            .disabled(!machine.canTerminateProcess)
                    }
                }
            }
            if let logNote = machine.logNote { Text(logNote).font(.caption).foregroundStyle(DesktopStyle.secondary) }
            if let query = machine.lastQueryText { Text(query).font(.caption).foregroundStyle(DesktopStyle.secondary) }
            if let transfer = machine.fileTransferText {
                Label(transfer, systemImage: "arrow.up.doc")
                    .font(.caption).foregroundStyle(DesktopStyle.secondary)
                    .help(transfer)
                    .accessibilityLabel(transfer)
            }
        }
        .padding(14)
        .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
        .overlay(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius).stroke(DesktopStyle.line, lineWidth: 1))
    }

    private var configIssue: String? {
        if case .config(let state) = machine.bundleStatus { return state.issue?.description }
        return nil
    }

    private func previewHeight(in size: CGSize) -> CGFloat {
        min(440, max(244, min(size.height * 0.41, size.width * 0.42)))
    }

    private func presentHomeSheet(_ set: @escaping (MachineController) -> Void) -> (MachineController) -> Void {
        { target in
            tabs.activateWelcome()
            DispatchQueue.main.async { set(target) }
        }
    }

    private func requestHomeSheet(_ set: @escaping (MachineController) -> Void) {
        presentHomeSheet(set)(machine)
    }

    private func storageSummary(_ config: BundleConfig) -> String {
        guard !config.disks.isEmpty else { return AppLocalization.string("home.none", defaultValue: "None") }
        let sizes: [UInt64?] = config.disks.map { disk in
            guard case .inBundle(let name) = disk.location else { return nil }
            let url = machine.entry.bundleURL.appendingPathComponent("disks", isDirectory: true).appendingPathComponent(name)
            guard let attributes = try? FileManager.default.attributesOfItem(atPath: url.path),
                  let size = attributes[.size] as? NSNumber, size.uint64Value > 0 else { return nil }
            return size.uint64Value
        }
        guard sizes.allSatisfy({ $0 != nil }) else {
            return AppLocalization.format("home.disk_count", defaultValue: "%d disks", arguments: [config.disks.count])
        }
        let gib = Double(sizes.compactMap { $0 }.reduce(UInt64(0), +)) / 1_073_741_824
        return AppLocalization.format("home.storage.gib", defaultValue: "%.1f GiB", arguments: [gib])
    }

    private func spec(_ symbol: String, _ title: String, _ value: String) -> some View {
        HStack(spacing: 10) {
            Image(systemName: symbol).font(.system(size: 16, weight: .medium)).foregroundStyle(DesktopStyle.blue).frame(width: 20)
            VStack(alignment: .leading, spacing: 3) {
                Text(title).font(.caption).foregroundStyle(DesktopStyle.secondary)
                Text(value).font(.callout.weight(.semibold)).foregroundStyle(DesktopStyle.text)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
    }

    private func showMachineInfo() {
        requestHomeSheet { library.infoMachine = $0 }
    }
}

struct MachineInfoSheet: View {
    @ObservedObject var machine: MachineController
    let hasIdentityConflict: Bool
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(spacing: 10) {
                Image(systemName: machine.config?.machineProfile == .windowsX64 ? "square.grid.2x2" : "display")
                    .font(.title2).foregroundStyle(DesktopStyle.blue)
                VStack(alignment: .leading, spacing: 4) {
                    Text(machine.displayName).font(.title3.weight(.semibold))
                    MachineStatusBadge(state: machine.runState)
                }
            }
            if let config = machine.config {
                GroupBox(AppLocalization.string("home.configuration", defaultValue: "Configuration")) {
                    Grid(alignment: .leading, horizontalSpacing: 20, verticalSpacing: 8) {
                        infoRow(AppLocalization.string("home.operating_system", defaultValue: "Operating system"), MachinePresentation.profileText(config.machineProfile))
                        infoRow(AppLocalization.string("home.processor", defaultValue: "Processor"), "\(config.vcpuCount) vCPU")
                        infoRow(AppLocalization.string("home.memory", defaultValue: "Memory"), MachinePresentation.memoryText(mib: config.memoryMiB))
                        infoRow(AppLocalization.string("home.network", defaultValue: "Network"), config.network == .nat ? "NAT" : AppLocalization.string("home.disabled", defaultValue: "Disabled"))
                        infoRow(AppLocalization.string("home.machine_id", defaultValue: "Machine ID"), config.identity)
                    }
                }
            }
            GroupBox(AppLocalization.string("home.location", defaultValue: "Location")) {
                Text(machine.entry.bundleURL.path).font(.caption).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            }
            if hasIdentityConflict {
                Label(AppLocalization.string("home.identity_conflict", defaultValue: "Another library entry has the same machine identity."), systemImage: "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(DesktopStyle.paused)
            }
            if let channel = machine.usbStorage {
                GroupBox(AppLocalization.string("usb.menu", defaultValue: "USB storage")) {
                    Text(channel.deviceName.map { "\($0) · \(channel.writable ? AppLocalization.string("home.read_write", defaultValue: "read and write") : AppLocalization.string("home.read_only", defaultValue: "read-only"))" }
                         ?? AppLocalization.string("home.usb.none", defaultValue: "No storage connected."))
                        .font(.caption).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { dismiss() }.keyboardShortcut(.defaultAction) }
        }
        .padding(20)
        .frame(width: 520)
    }

    private func infoRow(_ name: String, _ value: String) -> some View {
        GridRow {
            Text(name).foregroundStyle(DesktopStyle.secondary)
            Text(value).foregroundStyle(DesktopStyle.text).textSelection(.enabled)
        }
        .font(.caption)
    }
}

