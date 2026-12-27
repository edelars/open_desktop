import Foundation
import ODDisplay
import ODShared
import ODLocalization

// What the machine window says and does, as pure functions and small value types (S11-10). No AppKit and no window here: the tests
// (MachineWindowTests.swift) run without a screen. `MachineWindowController.swift` applies these decisions to a real window.
//
// The rules (STAGE_11.md S11-10, INPUT_TRANSPORT_V1.md section 11, open decisions 2 and 3):
// - "no signal", "stopped", "incompatible version" are text over a plain colour. A pause with a valid last frame keeps that frame
//   visible without an overlay; a pause before the first frame still reports the lack of signal.
// - Input is collected only in the explicit mode "captured". Outside it every key (Cmd-Q, Cmd-W, ...) belongs to the application,
//   and the host cursor is visible. In "captured" every key belongs to the guest, except the release chord.
// - Pause, stop, loss of the key window, loss of the input channel and closing the window release the capture.

// MARK: scaling (menu "Вид")

enum WindowScaling: CaseIterable, Equatable {
    /// "По размеру окна": the frame is scaled to the window with its aspect ratio kept.
    case fitWindow
    /// "Пиксель в пиксель": one guest pixel is one physical pixel.
    case pixelExact

    var presentMode: PresentMode {
        switch self {
        case .fitWindow: return .fit
        case .pixelExact: return .pixelExact
        }
    }

    init(_ mode: PresentMode) {
        self = mode == .pixelExact ? .pixelExact : .fitWindow
    }

    var menuTitle: String {
        switch self {
        case .fitWindow: return AppLocalization.string("display.scale-fit", defaultValue: "Fit to Window")
        case .pixelExact: return AppLocalization.string("display.scale-pixel-exact", defaultValue: "Pixel Perfect")
        }
    }
}

// MARK: capture of input

/// The release chord of the captured mode and the capture itself: Control + Option + Command + G. The key is the physical key `G`
/// (`kVK_ANSI_G` = 5), so the layout (for example the Russian one) does not matter. Shift must not be down.
struct CaptureChord: Equatable {
    var keyCode: UInt16

    static let toggle = CaptureChord(keyCode: 5)
    /// The text for titles and menus.
    static let symbols = "⌃⌥⌘G"

    func matches(keyCode: UInt16, control: Bool, option: Bool, command: Bool, shift: Bool) -> Bool {
        keyCode == self.keyCode && control && option && command && !shift
    }
}

/// "Captured" or not. A request to capture is refused unless the machine runs, the window is the key window and the input channel is
/// ready (`ACCEPT` received); the guest gets nothing in any other case. The refusal changes nothing.
struct InputCaptureModel: Equatable {
    enum Mode: Equatable {
        case released
        case captured
    }

    private(set) var mode = Mode.released

    var isCaptured: Bool { mode == .captured }

    static func canCapture(run: MachineRunState, windowIsKey: Bool, input: InputPhase?) -> Bool {
        guard run == .running, windowIsKey, case .ready = input else { return false }
        return true
    }

    /// The chord or the menu item: captured -> released always; released -> captured only when `canCapture`. Returns the mode.
    @discardableResult
    mutating func toggle(canCapture: Bool) -> Mode {
        switch mode {
        case .captured: mode = .released
        case .released: if canCapture { mode = .captured }
        }
        return mode
    }

    /// A change of the conditions (pause, stop, resigned key window, closed input channel): captured stays only while it can.
    /// Returns true when the mode changed.
    @discardableResult
    mutating func enforce(canCapture: Bool) -> Bool {
        guard mode == .captured, !canCapture else { return false }
        mode = .released
        return true
    }

    /// Unconditional release (the window is closing).
    mutating func release() { mode = .released }
}

// MARK: texts and overlays

enum MachineWindowModel {
    private static let grey = (red: 0.12, green: 0.12, blue: 0.14)
    private static let blue = (red: 0.08, green: 0.16, blue: 0.40)
    private static let red = (red: 0.40, green: 0.08, blue: 0.08)
    private static let amber = (red: 0.45, green: 0.28, blue: 0.04)
    private static let dark = (red: 0.10, green: 0.10, blue: 0.10)

    private static func overlay(_ text: String, _ color: (red: Double, green: Double, blue: Double)) -> DisplayOverlay {
        DisplayOverlay(text: text, red: color.red, green: color.green, blue: color.blue)
    }

    /// The text over the window, or nil when the frame itself is shown (running, reader state `showing`). Order of the rules:
    /// a machine that is not there ("Остановлено") first, then an incompatible version, then pause and shutdown, then the reader state.
    /// `endReason` (S11-11) is "Процесс машины завершился: <причина>" when the process crashed (a signal, or a status that is not 0): it is
    /// the second line of "Остановлено", in the colour of a failure.
    static func overlay(run: MachineRunState, frame: FrameReaderState, detail: String? = nil, endReason: String? = nil, guestScreen: Bool = false) -> DisplayOverlay? {
        switch run {
        case .stopped, .failed:
            var text = run == .failed
                ? AppLocalization.string("display.stopped-failed", defaultValue: "Stopped: machine failed")
                : AppLocalization.string("display.stopped", defaultValue: "Stopped")
            if let endReason { text += "\n\(endReason)" }
            if case let .incompatible(reason) = frame {
                text += "\n" + AppLocalization.format(
                    "display.incompatible-inline", defaultValue: "Incompatible version: %@", arguments: [detail ?? reason])
            }
            return overlay(text, run == .failed || endReason != nil ? red : dark)
        case .starting:
            return overlay(AppLocalization.string("display.starting", defaultValue: "Starting…"), grey)
        case .shuttingDown, .paused, .running:
            break
        }
        if case let .incompatible(reason) = frame {
            return overlay(AppLocalization.format(
                "display.incompatible", defaultValue: "Incompatible version\n%@", arguments: [detail ?? reason]), amber)
        }
        if run == .paused {
            if case .showing = frame { return nil }
            return overlay(AppLocalization.string("display.paused", defaultValue: "Paused"), blue)
        }
        if run == .shuttingDown { return overlay(AppLocalization.string("display.stopping", defaultValue: "Stopping…"), dark) }
        switch frame {
        case .showing: return nil
        case .connecting: return overlay(AppLocalization.string("display.no-signal", defaultValue: "No signal"), grey)
        case .noSignal:
            // Profile 128 (`guestScreen`): the executor's screen can be "no signal" for two reasons that the protocol does not tell apart: the
            // guest has set no mode yet (firmware, boot), or the executor's frame memory broke its contract / the mode cannot be shown
            // (REVIEW-vmhost A2). The second line says what to do about the second one.
            return overlay(guestScreen
                ? AppLocalization.string("display.no-signal-guest", defaultValue: "No signal\nThe guest has not set a screen mode yet, or its screen mode cannot be shown. The machine keeps running.")
                : AppLocalization.string("display.no-signal", defaultValue: "No signal"), grey)
        case .modeChanging: return overlay(AppLocalization.string("display.changing-mode", defaultValue: "Changing mode"), blue)
        case .disabled: return overlay(AppLocalization.string("display.disabled-by-guest", defaultValue: "Display disabled by guest"), dark)
        case let .disconnected(reason):
            return overlay(AppLocalization.format(
                "display.disconnected", defaultValue: "No signal: VMHost disconnected\n%@", arguments: [detail ?? reason]), red)
        case .incompatible: return nil // handled above
        }
    }

    /// Title of the window: the name and the mode of input; the chord is named in both modes.
    static func title(name: String, run: MachineRunState, captured: Bool) -> String {
        guard run == .running else {
            return AppLocalization.format("display.title-state", defaultValue: "%@ — %@", arguments: [name, MachinePresentation.stateText(run)])
        }
        return captured
            ? AppLocalization.format("display.title-captured", defaultValue: "%@ — Input captured (%@ to release)", arguments: [name, CaptureChord.symbols])
            : AppLocalization.format("display.title-released", defaultValue: "%@ — Input not captured (%@ to capture)", arguments: [name, CaptureChord.symbols])
    }

    /// A preview may show the retained frame while running or paused. Terminal and pre-start states
    /// clear its layer so a previous machine's image cannot linger in Home.
    static func previewAllowsFrame(run: MachineRunState) -> Bool { run == .running || run == .paused }

    /// Start and user resume select the VM tab. Wake resumes preserve the user's current Home/tab choice.
    static func shouldSelectTabAfterTransition(to state: MachineRunState, reason: ControlV2Reason?) -> Bool {
        state == .running && reason != .systemWake
    }


    /// Subtitle of the window: what the input channel does. While `GUEST_DELIVERY = 0` (the board has no input device yet) it says so.
    /// `profile` is the profile line of the machine ("... (test-only, без гостя)") and is appended.
    static func subtitle(input: InputPhase?, profile: String?, install: String? = nil) -> String {
        var parts: [String] = []
        switch input {
        case nil: break
        case .connecting: parts.append(AppLocalization.string("display.input-connecting", defaultValue: "Input: connecting…"))
        case .ready(guestDelivery: false): parts.append(AppLocalization.string("display.input-not-delivered", defaultValue: "Input is not delivered to the guest yet"))
        case .ready(guestDelivery: true): parts.append(AppLocalization.string("display.input-delivered", defaultValue: "Input is delivered to the guest"))
        case .closed: parts.append(AppLocalization.string("display.input-disconnected", defaultValue: "Input disconnected"))
        case .incompatible: parts.append(AppLocalization.string("display.input-incompatible", defaultValue: "Input disconnected: incompatible protocol version"))
        }
        if let profile { parts.append(profile) }
        // Profile 128: the phase of the installation from `INSTALL_PHASE` (a badge; the window never decides anything by it).
        if let install { parts.append(install) }
        return parts.joined(separator: " · ")
    }

    /// Profile 128 only (the guest has a keyboard that the host cannot reach with this chord): the item is enabled while the input is
    /// captured and delivered to the guest.
    static func canSendCtrlAltDelete(profile: MachineProfile?, captured: Bool, run: MachineRunState, input: InputPhase?) -> Bool {
        guard profile == .windowsX64, captured, run == .running, case .ready(guestDelivery: true)? = input else { return false }
        return true
    }

    /// Dynamic host resize requests are for the interactive Windows window. The unattended install boot has no interactive resize
    /// contract, including the short interval before its install status file is visible.
    static func usesDynamicDisplayModeRequests(
        profile: MachineProfile?, installMode: InstallMode, installStatus: InstallMachineStatus?, liveInstallPhase: InstallPhase?
    ) -> Bool {
        guard profile == .windowsX64 else { return false }
        if installMode == .unattended {
            if case .installing? = installStatus { return false }
            if liveInstallPhase == .installing { return false }
        }
        return true
    }

    /// Chooses a guest mode from the current drawable in backing pixels, proportionally fitting the device limits.
    static func displayModeRequest(drawableWidth: Int, drawableHeight: Int) -> DisplayModeRequest? {
        guard drawableWidth > 0, drawableHeight > 0 else { return nil }
        let factor = min(1, min(4096.0 / Double(drawableWidth), 2304.0 / Double(drawableHeight)))
        let width = max(1, Int((Double(drawableWidth) * factor).rounded(.down)))
        let height = max(1, Int((Double(drawableHeight) * factor).rounded(.down)))
        return DisplayModeRequest(width: UInt32(width), height: UInt32(height))
    }

    /// A click on the picture captures the input only for profile 128 (the other profiles keep the menu item and the chord).
    static func capturesByClick(profile: MachineProfile?) -> Bool { profile == .windowsX64 }

    /// The menu item that toggles the capture.
    static func captureMenuTitle(captured: Bool) -> String {
        AppLocalization.string(captured ? "display.release-input" : "display.capture-input",
                               defaultValue: captured ? "Release Input" : "Capture Input")
    }

    // MARK: closing

    enum ClosePolicy: Equatable {
        /// Nothing runs: the window closes without a question.
        case closeNow
        /// The machine runs or is paused: ask, and on a yes send `STOP` and close. The window cannot be opened again for this run
        /// (the frame socket is handed out once).
        case confirmStop
        /// The machine runs but `STOP` is not possible now (another request is in flight): do not close.
        case refuse
    }

    static func closePolicy(run: MachineRunState, hasSession: Bool, canStop: Bool) -> ClosePolicy {
        guard hasSession else { return .closeNow }
        switch run {
        case .running, .paused: return canStop ? .confirmStop : .refuse
        case .stopped, .starting, .shuttingDown, .failed: return .closeNow
        }
    }
}
