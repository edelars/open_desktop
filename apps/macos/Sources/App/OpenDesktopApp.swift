import AppKit
import SwiftUI
import ODLocalization

/// `OpenDesktop.app` (S11-05b window, S11-06b library). The application executes no guest code and does not link the engine: it lists
/// machines, spawns VMHost per machine through `ControlClientV2` and shows the state that the events and the exit status say.
@main
struct OpenDesktopApp: App {
    @StateObject private var model: LibraryModel
    /// The machine windows (S11-10): opens one on `running` and is the target of the menus "Вид" and "Машина".
    @StateObject private var windows: MachineWindowCenter
    @StateObject private var tabs: MachineTabWorkspace
    /// Sleep and wake, displays, free space, memory pressure (S11-12).
    @StateObject private var conditions: HostConditions
    /// Quit with running machines (S11-11): the question, `STOP`, the wait.
    @NSApplicationDelegateAdaptor(AppLifecycle.self) private var lifecycle

    init() {
        let arguments = Array(CommandLine.arguments.dropFirst())
        if (arguments.count == 2 || arguments.count == 3) && arguments[0].hasPrefix("--iosurface-relay-smoke") {
            let mode = arguments[0].replacingOccurrences(of: "--iosurface-relay-smoke", with: "")
            if mode == "-stale" { IOSurfaceStaleSmoke.run(bundle: arguments[1]) }
            if mode == "-surface" { IOSurfaceStaleSmoke.surfaceTransfer() }
            if mode == "-surface-hold" { IOSurfaceStaleSmoke.surfaceTransfer(hold: true) }
            if mode == "-frame" { IOSurfaceStaleSmoke.guestFramePool(imagePath: arguments[1]) }
            if mode == "-frame-hold" { IOSurfaceStaleSmoke.guestFramePool(imagePath: arguments[1], hold: true) }
            if mode == "-gpu" || mode == "-gpu-manual" {
                IOSurfaceGPUSmoke.run(imagePath: arguments[1], manual: mode == "-gpu-manual")
            }
            if mode == "-gpu-offscreen" { IOSurfaceGPUSmoke.run(imagePath: arguments[1], offscreen: true) }
            if mode == "-gpu-offscreen-hold" { IOSurfaceGPUSmoke.run(imagePath: arguments[1], offscreen: true, hold: true) }
            IOSurfaceRelaySmoke.run(bundle: arguments[1], mode: mode.isEmpty ? "normal" : String(mode.dropFirst()),
                                    crossService: arguments.count == 3 ? arguments[2] : nil)
        }
        if arguments.count == 4 && arguments[0] == "--native-conin-smoke" {
            DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + 1) {
                NativeConInSmoke.run(bundlePath: arguments[1], wrapperPath: arguments[2], logPath: arguments[3])
            }
        }
        let options: AppOptions
        do {
            options = try AppOptions(arguments: Array(CommandLine.arguments.dropFirst()))
        } catch {
            FileHandle.standardError.write(Data("OpenDesktop: \(error)\n".utf8))
            exit(2)
        }
        let vmhost = VMHostLocation.locate(options: options, bundleURL: Bundle.main.bundleURL)
        let center = MachineWindowCenter()
        let tabs = MachineTabWorkspace()
        center.tabWorkspace = tabs
        tabs.windowCenter = center
        let library = LibraryModel(
            catalog: .standard(), vmhost: vmhost, windowHost: center,
            logRevealer: { NSWorkspace.shared.activateFileViewerSelecting([$0]) })
        AppLifecycle.machines = { [weak library] in library?.machines ?? [] }
        AppLifecycle.reopenWelcome = { [weak tabs] in tabs?.activateWelcome() }
        library.load()
        tabs.library = library
        if let path = options.openBundle {
            // `--open <bundle>` (smoke S11-14): list the bundle and select it.
            // A refusal is in the banner of the window and in stderr (a smoke run has no one to read the window).
            if !library.open(bundle: URL(fileURLWithPath: path)) {
                let reason = [library.banner, library.bannerDetails].compactMap { $0 }.joined(separator: " ")
                FileHandle.standardError.write(Data("OpenDesktop: --open: \(reason)\n".utf8))
            } else if let selected = library.selected {
                tabs.open(selected)
            }
        }
        let host = HostConditions(machines: { [weak library] in library?.machines ?? [] }, store: UserDefaultsStore())
        host.onScreenParametersChange = { [weak center] in center?.screenParametersChanged() }
        host.onMemoryPressure = { [weak library] level in library?.setMemoryPressure(level) }
        host.start()
        if let kind = options.simulateHostEvent {
            // TEST-ONLY (`--simulate-host-event`): one handler, once, after the library is up. No real sleep and no real memory pressure.
            DispatchQueue.main.asyncAfter(deadline: .now() + 1) { host.simulate(kind) }
        }
        if let soakIndex = arguments.firstIndex(of: "--desktop-soak-test"),
           arguments.indices.contains(soakIndex + 2),
           let minutes = Double(arguments[soakIndex + 2]), minutes > 0,
           let machine = library.selected {
            // TEST-ONLY: keep a real app-owned machine/window alive for the S11-61 soak.
            let eventLogURL = URL(fileURLWithPath: arguments[soakIndex + 1])
            DispatchQueue.main.async {
                DesktopSoakTestMode.start(
                    machine: machine, host: host, windows: center,
                    logURL: eventLogURL, scoredMinutes: minutes,
                    clipboardPollCPUGate: arguments.contains("--clipboard-poll-cpu-gate"))
            }
        }
        _model = StateObject(wrappedValue: library)
        _windows = StateObject(wrappedValue: center)
        _tabs = StateObject(wrappedValue: tabs)
        _conditions = StateObject(wrappedValue: host)
    }

    var body: some Scene {
        Window("Open Desktop", id: "library") {
            LibraryView(model: model, tabs: tabs)
                .environment(\.locale, AppLocalization.locale)
        }
        .commands {
            MachineCommands(model: model, windows: windows, tabs: tabs, conditions: conditions)
            DisplayViewCommands(windows: windows)
            MachineTabCommands(tabs: tabs)
        }
    }
}
