import Darwin
import Foundation
import ODLocalization
@testable import ODDisplay
@testable import ODShared
import XCTest
@testable import OpenDesktop

// Tests of the machine window of S11-10 (Sources/App/MachineWindowModel.swift, and the window host of MachineController.swift).
// No window, no Metal, no process: the model decides, the controller only applies. Every machine here is test-only, without a guest.
// Run: `swift test --filter MachineWindow` from apps/.

private func text(_ run: MachineRunState, _ frame: FrameReaderState, detail: String? = nil) -> String? {
    MachineWindowModel.overlay(run: run, frame: frame, detail: detail)?.text
}

private func localized(_ key: String, _ fallback: String) -> String {
    AppLocalization.string(key, defaultValue: fallback)
}

private func localizedFormat(_ key: String, _ fallback: String, _ arguments: [CVarArg]) -> String {
    AppLocalization.format(key, defaultValue: fallback, arguments: arguments)
}

final class MachineWindowOverlayXCTests: XCTestCase {
    func testRunningAndShowingDrawsTheFrameWithoutText() {
        XCTAssertNil(MachineWindowModel.overlay(run: .running, frame: .showing))
    }

    /// REVIEW-vmhost A2: profile 128 names the guest screen in its "no signal" (a mode the host cannot show, a fault of the executor).
    func testNoSignalOfProfile128NamesTheGuestScreenInEveryLanguage() throws {
        let plain = MachineWindowModel.overlay(run: .running, frame: .noSignal)?.text
        let guest = MachineWindowModel.overlay(run: .running, frame: .noSignal, guestScreen: true)?.text
        XCTAssertEqual(guest, localized("display.no-signal-guest", "x"))
        XCTAssertNotEqual(guest, plain)
        XCTAssertTrue(try XCTUnwrap(guest).hasPrefix(try XCTUnwrap(plain)), "the first line is the usual one")
        XCTAssertNil(MachineWindowModel.overlay(run: .running, frame: .showing, guestScreen: true))
        XCTAssertEqual(MachineWindowModel.overlay(run: .stopped, frame: .noSignal, guestScreen: true)?.text, text(.stopped, .noSignal))
        for language in ["en", "es", "ru"] {
            let path = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
                .appendingPathComponent("Resources/\(language).lproj/Localizable.strings").path
            let strings = try String(contentsOfFile: path, encoding: .utf8)
            XCTAssertTrue(strings.contains("\"display.no-signal-guest\" = "), language)
        }
    }

    func testRunningWithoutAFrameSaysNoSignal() {
        XCTAssertEqual(text(.running, .connecting), localized("display.no-signal", "No signal"))
        XCTAssertEqual(text(.running, .noSignal), localized("display.no-signal", "No signal"))
    }

    func testPauseKeepsTheLastFrameWithoutAnOverlay() {
        XCTAssertNil(MachineWindowModel.overlay(run: .paused, frame: .showing))
        XCTAssertEqual(text(.paused, .noSignal), localized("display.paused", "Paused"))
    }

    func testStoppedAndFailedAreTextWhateverTheReaderSays() {
        for frame: FrameReaderState in [.showing, .connecting, .disconnected("EOF")] {
            XCTAssertEqual(text(.stopped, frame), localized("display.stopped", "Stopped"))
            XCTAssertEqual(text(.failed, frame), localized("display.stopped-failed", "Stopped: machine failed"))
        }
    }

    func testIncompatibleVersionIsNamedWithItsReason() {
        let expected = localizedFormat("display.incompatible", "Incompatible version\n%@", ["version 9"])
        XCTAssertEqual(text(.running, .incompatible("version 9")), expected)
        XCTAssertEqual(text(.paused, .incompatible("version 9")), expected, "pause does not hide the cause")
        XCTAssertEqual(
            text(.running, .incompatible("version 9"), detail: "other version"),
            localizedFormat("display.incompatible", "Incompatible version\n%@", ["other version"])
        )
    }

    func testStoppedKeepsTheReasonOfAnIncompatibleReader() {
        XCTAssertEqual(
            text(.stopped, .incompatible("version 9")),
            localized("display.stopped", "Stopped") + "\n" + localizedFormat("display.incompatible-inline", "Incompatible version: %@", ["version 9"])
        )
    }

    func testOtherReaderStatesHaveTheirOwnWords() {
        XCTAssertEqual(text(.running, .modeChanging), localized("display.changing-mode", "Changing mode"))
        XCTAssertEqual(text(.running, .disabled), localized("display.disabled-by-guest", "Display disabled by guest"))
        XCTAssertEqual(text(.running, .disconnected("EOF")), localizedFormat("display.disconnected", "No signal: VMHost disconnected\n%@", ["EOF"]))
        XCTAssertEqual(text(.shuttingDown, .showing), localized("display.stopping", "Stopping…"))
        XCTAssertEqual(text(.starting, .connecting), localized("display.starting", "Starting…"))
    }

    /// Running and paused preserve an accepted frame. Every other combination draws an informative overlay.
    func testRunningAndPausedShowingDrawTheLastFrame() {
        let runs: [MachineRunState] = [.stopped, .starting, .running, .paused, .shuttingDown, .failed]
        let frames: [FrameReaderState] = [
            .connecting, .noSignal, .modeChanging, .showing, .disabled, .disconnected("x"), .incompatible("y"),
        ]
        for run in runs {
            for frame in frames {
                let overlay = MachineWindowModel.overlay(run: run, frame: frame)
                if (run == .running || run == .paused) && frame == .showing {
                    XCTAssertNil(overlay)
                } else {
                    XCTAssertNotNil(overlay, "\(run) \(frame.name) must not draw a (possibly frozen) frame")
                    XCTAssertFalse(overlay?.text.isEmpty ?? true)
                }
            }
        }
    }

    func testPreviewShowsOnlyRunningAndPausedFrames() {
        for state: MachineRunState in [.stopped, .starting, .shuttingDown, .failed] {
            XCTAssertFalse(MachineWindowModel.previewAllowsFrame(run: state))
        }
        XCTAssertTrue(MachineWindowModel.previewAllowsFrame(run: .running))
        XCTAssertTrue(MachineWindowModel.previewAllowsFrame(run: .paused))
    }

    func testOnlyUserTransitionsSelectTheRunningVMTab() {
        XCTAssertTrue(MachineWindowModel.shouldSelectTabAfterTransition(to: .running, reason: .user))
        XCTAssertTrue(MachineWindowModel.shouldSelectTabAfterTransition(to: .running, reason: nil))
        XCTAssertFalse(MachineWindowModel.shouldSelectTabAfterTransition(to: .running, reason: .systemWake))
        XCTAssertFalse(MachineWindowModel.shouldSelectTabAfterTransition(to: .paused, reason: .user))
    }

    func testPixelPerfectFallsBackToFitInsteadOfCroppingAnOversizedGuestFrame() {
        XCTAssertEqual(DisplayPresentation.safeMode(
            requested: .pixelExact, frameWidth: 1920, frameHeight: 1080, targetWidth: 1600, targetHeight: 900), .fit)
        XCTAssertEqual(DisplayPresentation.safeMode(
            requested: .pixelExact, frameWidth: 800, frameHeight: 600, targetWidth: 1600, targetHeight: 1200), .pixelExact)
        XCTAssertEqual(DisplayPresentation.safeMode(
            requested: .fit, frameWidth: 1920, frameHeight: 1080, targetWidth: 1600, targetHeight: 900), .fit)
    }
}

final class MachineWindowTextXCTests: XCTestCase {
    func testTitleNamesTheModeOfInputAndTheChord() {
        XCTAssertEqual(
            MachineWindowModel.title(name: "Тест", run: .running, captured: false),
            localizedFormat("display.title-released", "%@ — Input not captured (%@ to capture)", ["Тест", CaptureChord.symbols]))
        XCTAssertEqual(
            MachineWindowModel.title(name: "Тест", run: .running, captured: true),
            localizedFormat("display.title-captured", "%@ — Input captured (%@ to release)", ["Тест", CaptureChord.symbols]))
    }

    func testTitleOfAMachineThatDoesNotRunHasNoCaptureText() {
        XCTAssertEqual(
            MachineWindowModel.title(name: "Тест", run: .paused, captured: false),
            localizedFormat("display.title-state", "%@ — %@", ["Тест", MachinePresentation.stateText(.paused)])
        )
        XCTAssertEqual(
            MachineWindowModel.title(name: "Тест", run: .stopped, captured: false),
            localizedFormat("display.title-state", "%@ — %@", ["Тест", MachinePresentation.stateText(.stopped)])
        )
    }

    func testSubtitleSaysThatInputIsNotDeliveredToTheGuest() {
        let subtitle = MachineWindowModel.subtitle(input: .ready(guestDelivery: false), profile: nil)
        XCTAssertEqual(subtitle, localized("display.input-not-delivered", "Input is not delivered to the guest yet"))
        XCTAssertEqual(
            MachineWindowModel.subtitle(input: .ready(guestDelivery: false), profile: "Тестовый узор (test-only, без гостя)"),
            localized("display.input-not-delivered", "Input is not delivered to the guest yet") + " · Тестовый узор (test-only, без гостя)")
    }

    func testSubtitleOfOtherInputPhases() {
        XCTAssertEqual(MachineWindowModel.subtitle(input: .connecting, profile: nil), localized("display.input-connecting", "Input: connecting…"))
        XCTAssertEqual(MachineWindowModel.subtitle(input: .closed("EOF"), profile: nil), localized("display.input-disconnected", "Input disconnected"))
        XCTAssertEqual(MachineWindowModel.subtitle(input: .incompatible(9), profile: nil), localized("display.input-incompatible", "Input disconnected: incompatible protocol version"))
        XCTAssertEqual(MachineWindowModel.subtitle(input: .ready(guestDelivery: true), profile: nil), localized("display.input-delivered", "Input is delivered to the guest"))
        XCTAssertEqual(MachineWindowModel.subtitle(input: nil, profile: nil), "")
    }

    func testCaptureMenuTitle() {
        XCTAssertEqual(MachineWindowModel.captureMenuTitle(captured: false), localized("display.capture-input", "Capture Input"))
        XCTAssertEqual(MachineWindowModel.captureMenuTitle(captured: true), localized("display.release-input", "Release Input"))
    }
}

final class InputCaptureXCTests: XCTestCase {
    private let ready = InputPhase.ready(guestDelivery: false)

    func testStartsReleased() {
        XCTAssertEqual(InputCaptureModel().mode, .released)
        XCTAssertFalse(InputCaptureModel().isCaptured)
    }

    func testCanCaptureOnlyWhileRunningKeyAndReady() {
        XCTAssertTrue(InputCaptureModel.canCapture(run: .running, windowIsKey: true, input: ready))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .paused, windowIsKey: true, input: ready))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .stopped, windowIsKey: true, input: ready))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .shuttingDown, windowIsKey: true, input: ready))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .running, windowIsKey: false, input: ready))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .running, windowIsKey: true, input: .connecting))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .running, windowIsKey: true, input: .closed("EOF")))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .running, windowIsKey: true, input: .incompatible(2)))
        XCTAssertFalse(InputCaptureModel.canCapture(run: .running, windowIsKey: true, input: nil))
    }

    func testToggleCapturesAndReleases() {
        var model = InputCaptureModel()
        XCTAssertEqual(model.toggle(canCapture: true), .captured)
        XCTAssertTrue(model.isCaptured)
        XCTAssertEqual(model.toggle(canCapture: true), .released)
    }

    func testRefusedCaptureChangesNothing() {
        var model = InputCaptureModel()
        XCTAssertEqual(model.toggle(canCapture: false), .released)
    }

    func testReleaseChordWorksEvenWhenCaptureWouldBeRefused() {
        // The way out never depends on the conditions.
        var model = InputCaptureModel()
        model.toggle(canCapture: true)
        XCTAssertEqual(model.toggle(canCapture: false), .released)
    }

    func testLostConditionsReleaseTheCapture() {
        var model = InputCaptureModel()
        model.toggle(canCapture: true)
        XCTAssertFalse(model.enforce(canCapture: true), "still possible: stays captured")
        XCTAssertTrue(model.isCaptured)
        XCTAssertTrue(model.enforce(canCapture: false), "pause, stop, resigned key window or a closed channel")
        XCTAssertEqual(model.mode, .released)
        XCTAssertFalse(model.enforce(canCapture: false), "nothing to release twice")
    }

    func testReleaseIsUnconditional() {
        var model = InputCaptureModel()
        model.toggle(canCapture: true)
        model.release()
        XCTAssertEqual(model.mode, .released)
    }

    func testChordIsControlOptionCommandOnThePhysicalKeyG() {
        let chord = CaptureChord.toggle
        XCTAssertEqual(chord.keyCode, 5, "kVK_ANSI_G")
        XCTAssertTrue(chord.matches(keyCode: 5, control: true, option: true, command: true, shift: false))
        XCTAssertFalse(chord.matches(keyCode: 5, control: true, option: true, command: false, shift: false))
        XCTAssertFalse(chord.matches(keyCode: 5, control: true, option: false, command: true, shift: false))
        XCTAssertFalse(chord.matches(keyCode: 5, control: false, option: true, command: true, shift: false))
        XCTAssertFalse(chord.matches(keyCode: 5, control: true, option: true, command: true, shift: true))
        XCTAssertFalse(chord.matches(keyCode: 4, control: true, option: true, command: true, shift: false))
        XCTAssertEqual(CaptureChord.symbols, "⌃⌥⌘G")
    }

    func testTheKeyCodeIsTheOneOfTheHIDTable() {
        // `G` of the table of HIDUsage.swift (usage 0x0A): the chord names the same physical key that the guest would get.
        XCTAssertEqual(HIDUsage.usage(forKeyCode: CaptureChord.toggle.keyCode), 0x0A)
    }
}

final class WindowScalingXCTests: XCTestCase {
    func testTheTwoModesMapToThePresenterModes() {
        XCTAssertEqual(WindowScaling.fitWindow.presentMode, .fit)
        XCTAssertEqual(WindowScaling.pixelExact.presentMode, .pixelExact)
        XCTAssertEqual(WindowScaling(.fit), .fitWindow)
        XCTAssertEqual(WindowScaling(.pixelExact), .pixelExact)
        XCTAssertEqual(WindowScaling.allCases.count, 2)
    }

    func testMenuWords() {
        XCTAssertEqual(WindowScaling.fitWindow.menuTitle, localized("display.scale-fit", "Fit to Window"))
        XCTAssertEqual(WindowScaling.pixelExact.menuTitle, localized("display.scale-pixel-exact", "Pixel Perfect"))
    }
}

final class MachineWindowCloseXCTests: XCTestCase {
    func testRunningAndPausedAskBeforeClosing() {
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .running, hasSession: true, canStop: true), .confirmStop)
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .paused, hasSession: true, canStop: true), .confirmStop)
    }

    func testBusyMachineIsNotClosedBehindItsBack() {
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .running, hasSession: true, canStop: false), .refuse)
    }

    func testNothingRunningClosesWithoutAQuestion() {
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .stopped, hasSession: true, canStop: false), .closeNow)
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .failed, hasSession: true, canStop: false), .closeNow)
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .shuttingDown, hasSession: true, canStop: true), .closeNow)
        XCTAssertEqual(MachineWindowModel.closePolicy(run: .stopped, hasSession: false, canStop: false), .closeNow)
    }
}

// MARK: the window host of the controller

private final class HostSession: MachineSession {
    var displayTaken = 0
    var inputTaken = 0
    func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion) {}
    func requestStart(completion: @escaping ControlClientV2.Completion) {}
    func requestPause(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {}
    func requestResume(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {}
    func requestStop(completion: @escaping ControlClientV2.Completion) {}
    func requestQuery(completion: @escaping ControlClientV2.Completion) {}
    func terminateSession() {}
    func takeDisplaySocket() -> Int32? { displayTaken += 1; return displayTaken == 1 ? 77 : nil }
    func takeInputSocket() -> Int32? { inputTaken += 1; return inputTaken == 1 ? 78 : nil }
}

private final class RecordingHost: MachineWindowHost {
    var states: [MachineRunState] = []
    func machine(_ machine: MachineController, didChange state: MachineRunState) { states.append(state) }
}

final class MachineWindowHostXCTests: XCTestCase {
    private var launches: [ControlClientLaunch] = []
    private var handlers: [ControlClientV2.EventHandler] = []
    private let session = HostSession()

    private func makeController(host: MachineWindowHost?) -> MachineController {
        let location = VMHostLocation(url: URL(fileURLWithPath: "/x/od-vmhost"), source: .argument, isExecutable: true)
        let entry = CatalogEntry(bundleURL: URL(fileURLWithPath: "/x/Тест.odvm"))
        let machine = MachineController(
            entry: entry, status: .config(.valid(BundleConfig(name: "Тест"))), vmhost: location,
            launcher: { [self] launch, handler in
                launches.append(launch)
                handlers.append(handler)
                return session
            }, hostMemoryBytes: 64 << 30)
        machine.windowHost = host
        return machine
    }

    func testWithoutHostNoFrameAndNoInputSocketIsRequested() {
        let machine = makeController(host: nil)
        machine.start()
        XCTAssertFalse(launches[0].displayChannel)
        XCTAssertFalse(launches[0].inputChannel)
    }

    func testWithHostBothSocketsAreRequestedAndHandedOutOnce() {
        let host = RecordingHost()
        let machine = makeController(host: host)
        machine.start()
        XCTAssertTrue(launches[0].displayChannel, "--display-fd 5")
        XCTAssertTrue(launches[0].inputChannel, "--input-fd 4")
        let first = machine.takeDisplayChannels()
        XCTAssertEqual(first.display, 77)
        XCTAssertEqual(first.input, 78)
        let second = machine.takeDisplayChannels()
        XCTAssertNil(second.display, "the frame socket is handed out once per run")
        XCTAssertNil(second.input)
    }

    func testHostSeesTheStatesThatEventsMake() {
        let host = RecordingHost()
        let machine = makeController(host: host)
        machine.start()
        handlers[0](.stateChanged(from: .stopped, to: .running, reason: 0, requestID: 0))
        handlers[0](.stateChanged(from: .running, to: .paused, reason: 0, requestID: 0))
        handlers[0](.exited(ControlClientExit(termination: .exited(0), startRejection: nil)))
        XCTAssertEqual(host.states, [.running, .paused, .stopped])
    }

    func testNoSessionNoSockets() {
        let machine = makeController(host: RecordingHost())
        let channels = machine.takeDisplayChannels()
        XCTAssertNil(channels.display)
        XCTAssertNil(channels.input)
    }
}

// MARK: the real VMHost, frames and input without a window

/// The path of S11-10 without the window: the real `od-vmhost` started with `--display-fd 5` and `--input-fd 4`, the frame reader of
/// `MachineFrameSession` with a real `MetalPresenter`, and the input channel. It shows that frames arrive, that the input channel
/// reaches READY with `GUEST_DELIVERY = 0`, and that the end of the machine ends the reader. Skipped without `od-vmhost` or a Metal device.
final class MachineWindowRealHostXCTests: XCTestCase {
    private func vmhostPath() -> String? {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
                .appendingPathComponent(".build/debug/od-vmhost").path,
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    private func reply(_ send: (@escaping ControlClientV2.Completion) -> Void) -> Result<ControlV2Reply, ControlClientError>? {
        let semaphore = DispatchSemaphore(value: 0)
        var result: Result<ControlV2Reply, ControlClientError>?
        send { reply in
            result = reply
            semaphore.signal()
        }
        return semaphore.wait(timeout: .now() + 30) == .success ? result : nil
    }

    private func spin(until condition: () -> Bool, seconds: TimeInterval = 15) -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        return condition()
    }

    func testFramesAndInputReachTheWindowSideAndTheEndOfTheMachineEndsTheReader() throws {
        guard let vmhost = vmhostPath() else { throw XCTSkip("od-vmhost is not built next to the tests (run `swift build` first)") }
        let presenter: MetalPresenter
        do { presenter = try MetalPresenter() } catch { throw XCTSkip("no Metal device: \(error)") }
        let bundle = FileManager.default.temporaryDirectory.appendingPathComponent("od-window-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: bundle) }

        let queue = DispatchQueue(label: "window-test-events")
        let ready = DispatchSemaphore(value: 0)
        let client = try ControlClientV2.launch(
            ControlClientLaunch(vmhostPath: vmhost, bundlePath: bundle.path, displayChannel: true, inputChannel: true),
            deliveryQueue: queue
        ) { event in if event == .ready { ready.signal() } }
        XCTAssertEqual(ready.wait(timeout: .now() + 30), .success)
        guard let displayFD = client.takeDisplaySocket(), let inputFD = client.takeInputSocket() else { return XCTFail("no sockets") }

        let channel = try InputChannelUI(fd: inputFD, protocolVersion: 2)
        let frames = MachineFrameSession(fd: displayFD, presenter: presenter)
        var states: [FrameReaderState] = []
        var shownFrames: [ShownFrame] = []
        frames.onUpdate = { _, screen, state, shown in
            guard screen == 0 else { return }
            states.append(state)
            if let shown { shownFrames.append(shown) }
        }
        // The window opens on `running`: the reader and the channel start only after START, as in `MachineWindowCenter`.
        XCTAssertNotNil(reply { client.configure(BundleConfig(name: "m").controlConfigure(), completion: $0) })
        guard case .success(.ack(let started))? = reply({ client.start(completion: $0) }) else { return XCTFail("START failed") }
        XCTAssertEqual(started.state, ControlV2State.running.rawValue)
        channel.start()
        frames.start()

        XCTAssertTrue(spin { states.last == .showing }, "no frame: \(states)")
        XCTAssertNotNil(shownFrames.last, "a shown frame is published for the absolute position of the mouse")
        XCTAssertNotNil(presenter.shownSize, "the frame is in the presenter")
        XCTAssertTrue(spin { channel.state == .ready }, "the input channel did not reach READY: \(channel.state)")
        XCTAssertEqual(channel.guestDelivery, false, "GUEST_DELIVERY = 0")

        // The model decides the text from these real states.
        XCTAssertNil(MachineWindowModel.overlay(run: .running, frame: states.last ?? .connecting))
        XCTAssertNil(MachineWindowModel.overlay(run: .paused, frame: states.last ?? .connecting))

        guard case .success? = reply({ client.stop(completion: $0) }) else { return XCTFail("STOP failed") }
        XCTAssertTrue(spin { states.last?.isTerminal == true }, "the reader did not end with the machine: \(states)")
        XCTAssertEqual(MachineWindowModel.overlay(run: .stopped, frame: states.last ?? .connecting)?.text,
                       localized("display.stopped", "Stopped"))
        XCTAssertNil(presenter.shownSize, "no frame stays in the presenter after the end")
        channel.shutdown()
        frames.stop()
    }
}

// MARK: S10-15 product window lifecycle smoke

/// Opt-in native smoke for the real MachineController → ControlClientV2 → VMHost → MachineWindowCenter path. It deliberately uses
/// NSWindow.performClose so the product delegate and confirmation/STOP policy run. Run with
/// `OD_RUN_PRODUCT_WINDOW_LIFECYCLE=1 swift test --package-path apps --filter MachineWindowProductLifecycleXCTests` on macOS.
final class MachineWindowProductLifecycleXCTests: XCTestCase {
    private struct SeenFrame {
        let runID: UUID
        let frame: AcceptedFrame
        let acceptedCount: Int
        let fingerprint: UInt64
    }

    private final class LifecycleEventLog {
        private let lock = NSLock()
        private var events: [(UUID, MachineWindowLifecycleTestEvent)] = []

        func append(runID: UUID, event: MachineWindowLifecycleTestEvent) {
            lock.lock()
            events.append((runID, event))
            lock.unlock()
        }

        func contains(where predicate: ((UUID, MachineWindowLifecycleTestEvent)) -> Bool) -> Bool {
            lock.lock()
            defer { lock.unlock() }
            return events.contains(where: predicate)
        }

        func events(for runID: UUID) -> [MachineWindowLifecycleTestEvent] {
            lock.lock()
            defer { lock.unlock() }
            return events.filter { $0.0 == runID }.map(\.1)
        }
    }

    private final class TriggerSocket {
        private final class ListenerState {
            private let listener: Int32
            private let queue = DispatchQueue(label: "od.product-window-lifecycle-socket")
            private let connected = DispatchSemaphore(value: 0)
            private let listenerCancelled = DispatchSemaphore(value: 0)
            private var clients: [Int32] = []
            private var sent = Set<Int32>()
            private var stopped = false
            private var cleanupFinished = false
            private var source: DispatchSourceRead?
            let path: String

            init(path: String) throws {
                self.path = path
                listener = socket(AF_UNIX, SOCK_STREAM, 0)
                guard listener >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
                var address = sockaddr_un()
                address.sun_family = sa_family_t(AF_UNIX)
                address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
                let encodedPath = path.utf8CString
                guard encodedPath.count < MemoryLayout.size(ofValue: address.sun_path) else {
                    Darwin.close(listener)
                    throw NSError(domain: NSPOSIXErrorDomain, code: Int(ENAMETOOLONG))
                }
                withUnsafeMutableBytes(of: &address.sun_path) { bytes in
                    bytes.copyBytes(from: encodedPath.map { UInt8(bitPattern: $0) })
                }
                let bound = withUnsafePointer(to: &address) { pointer in
                    pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                        Darwin.bind(listener, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
                    }
                }
                guard bound == 0, listen(listener, 4) == 0 else {
                    let code = errno
                    Darwin.close(listener)
                    throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
                }
                let flags = fcntl(listener, F_GETFL)
                guard flags >= 0, fcntl(listener, F_SETFL, flags | O_NONBLOCK) == 0 else {
                    let code = errno
                    Darwin.close(listener)
                    throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
                }
                let source = DispatchSource.makeReadSource(fileDescriptor: listener, queue: queue)
                source.setEventHandler { [state = self] in state.acceptAvailable() }
                let listenerDescriptor = listener
                let cancellationSignal = listenerCancelled
                source.setCancelHandler { [state = self, cancellationSignal, listenerDescriptor] in
                    // This runs on the same serial queue as acceptAvailable, after no more accepts can race cleanup.
                    Darwin.close(listenerDescriptor)
                    for client in state.clients { Darwin.close(client) }
                    state.clients.removeAll()
                    state.sent.removeAll()
                    unlink(state.path)
                    state.cleanupFinished = true
                    state.source = nil // break the ListenerState -> source -> handler -> ListenerState cycle
                    cancellationSignal.signal()
                }
                self.source = source
                source.resume()
            }

            /// The dispatch source serializes accept and shutdown; no blocking accept can race listener close.
            private func acceptAvailable() {
                while !stopped {
                    let client = Darwin.accept(listener, nil, nil)
                    if client < 0 {
                        if errno == EAGAIN || errno == EWOULDBLOCK { return }
                        return
                    }
                    var noSigpipe: Int32 = 1
                    guard setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &noSigpipe, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
                        Darwin.close(client)
                        continue
                    }
                    clients.append(client)
                    connected.signal()
                }
            }

            /// Called only after the product auxiliary window's native `willClose` callback has returned.
            func triggerNextFrame() throws {
                let deadline = Date().addingTimeInterval(10)
                while Date() < deadline {
                    let didSend = try queue.sync { () throws -> Bool in
                        guard !stopped, let client = clients.first(where: { !sent.contains($0) }) else { return false }
                        sent.insert(client)
                        var byte: UInt8 = 1
                        let written = Darwin.send(client, &byte, 1, MSG_DONTWAIT)
                        guard written == 1 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
                        return true
                    }
                    if didSend { return }
                    _ = connected.wait(timeout: .now() + 0.1)
                }
                throw NSError(domain: "ProductWindowLifecycle", code: 1, userInfo: [NSLocalizedDescriptionKey: "VMHost did not connect to the inherited lifecycle test socket"])
            }

            @discardableResult
            func close() -> Bool {
                let alreadyFinished = queue.sync { () -> Bool in
                    guard !cleanupFinished else { return true }
                    guard !stopped else { return false }
                    stopped = true
                    source?.cancel()
                    return false
                }
                if alreadyFinished { return true }
                guard listenerCancelled.wait(timeout: .now() + 5) == .success else {
                    // The cancel handler retains this state and its descriptors; it will finish cleanup if the queue resumes.
                    return false
                }
                return true
            }
        }

        private let state: ListenerState
        let path: String

        init(path: String) throws {
            self.path = path
            state = try ListenerState(path: path)
        }

        deinit { _ = state.close() }

        func triggerNextFrame() throws { try state.triggerNextFrame() }
        @discardableResult
        func close() -> Bool { state.close() }
    }

    private final class RetainedAnnouncementCallbacks {
        private let lock = NSLock()
        private var callbacks: [UUID: () -> Void] = [:]

        func retain(_ callback: @escaping () -> Void, for runID: UUID) {
            lock.lock()
            callbacks[runID] = callback
            lock.unlock()
        }

        func take(for runID: UUID) -> (() -> Void)? {
            lock.lock()
            defer { lock.unlock() }
            return callbacks.removeValue(forKey: runID)
        }
    }

    private func vmhostPath() -> String? {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
                .appendingPathComponent(".build/debug/od-vmhost").path,
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    private func spin(until condition: () -> Bool, seconds: TimeInterval = 20) -> Bool {
        let deadline = Date().addingTimeInterval(seconds)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        return condition()
    }

    private func processIsAlive(_ pid: pid_t?) -> Bool {
        guard let pid else { return false }
        return Darwin.kill(pid, 0) == 0 || errno == EPERM
    }

    private func isReaderDescriptorClosed(_ event: MachineWindowLifecycleTestEvent) -> Bool {
        if case .frameReaderDescriptorClosed = event { return true }
        return false
    }

    private func isReaderThreadFinished(_ event: MachineWindowLifecycleTestEvent) -> Bool {
        if case .frameReaderThreadFinished = event { return true }
        return false
    }

    private func isInputDescriptorClosed(_ event: MachineWindowLifecycleTestEvent) -> Bool {
        if case .inputDescriptorClosed = event { return true }
        return false
    }

    private func isInputShutdown(_ event: MachineWindowLifecycleTestEvent) -> Bool {
        if case .inputShutdown = event { return true }
        return false
    }

    private func isInputShutdownClosed(_ event: MachineWindowLifecycleTestEvent) -> Bool {
        if case .inputShutdown(phase: .closed(_)) = event { return true }
        return false
    }

    private func makeMachine(profile: MachineProfile, vmhost: String, root: URL, name: String) throws -> MachineController {
        let bundle = root.appendingPathComponent("\(name).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        let config = BundleConfig(name: name, machineProfile: profile)
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        let location = VMHostLocation(url: URL(fileURLWithPath: vmhost), source: .argument, isExecutable: true)
        return MachineController(
            entry: CatalogEntry(bundleURL: bundle), status: .config(BundleConfigCodec.read(bundle: bundle)), vmhost: location)
    }

    private func auxiliaryWindow(name: String) -> NSWindow? {
        NSApp.windows.first {
            $0.title == AppLocalization.format("display.screen-title", defaultValue: "%@ — Display 1", arguments: [name]) && $0.isVisible
        }
    }

    func testProductWindowsFollowRealVMHostLifecycle() throws {
        guard ProcessInfo.processInfo.environment["OD_RUN_PRODUCT_WINDOW_LIFECYCLE"] == "1" else {
            throw XCTSkip("opt-in native product lifecycle smoke")
        }
        guard let vmhost = vmhostPath() else { throw XCTSkip("od-vmhost is not built next to the tests (run `swift build --package-path apps` first)") }
        do { _ = try MetalPresenter() } catch { throw XCTSkip("no Metal device: \(error)") }
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("od-product-window-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        // sockaddr_un has a short path limit; keep the listener name in /private/tmp while bundles stay under the system temporary root.
        let socketPath = "/private/tmp/od-lifecycle-\(UUID().uuidString).sock"
        let trigger = try TriggerSocket(path: socketPath)
        defer { XCTAssertTrue(trigger.close(), "lifecycle socket cleanup completed within its bounded wait") }
        let priorSocket = ProcessInfo.processInfo.environment["OD_TEST_WINDOW_LIFECYCLE_SOCKET"]
        setenv("OD_TEST_WINDOW_LIFECYCLE_SOCKET", socketPath, 1)
        defer {
            if let priorSocket { setenv("OD_TEST_WINDOW_LIFECYCLE_SOCKET", priorSocket, 1) }
            else { unsetenv("OD_TEST_WINDOW_LIFECYCLE_SOCKET") }
        }

        // One-screen profile through the same product host path: no auxiliary NSWindow is created.
        let single = try makeMachine(profile: .displayTestPattern, vmhost: vmhost, root: root, name: "Single")
        let singleCenter = MachineWindowCenter()
        defer {
            if single.hasSession { single.stop(); _ = spin { !single.hasSession } }
            singleCenter.window(for: single)?.display.window.close()
        }
        single.windowHost = singleCenter
        var singleFrames: [SeenFrame] = []
        singleCenter.acceptedFrameObserverForTesting = { _, runID, screen, frame, count, fingerprint in
            singleFrames.append(SeenFrame(runID: runID, frame: frame, acceptedCount: count, fingerprint: fingerprint))
        }
        single.start()
        XCTAssertTrue(spin { single.runState == .running && singleCenter.window(for: single) != nil })
        guard let singleWindow = singleCenter.window(for: single) else { return XCTFail("product center did not open screen 0") }
        XCTAssertTrue(spin { singleFrames.contains { $0.runID == singleWindow.runIDForTesting && $0.frame.generation == 1 } })
        XCTAssertTrue(singleWindow.display.window.isVisible)
        XCTAssertNil(auxiliaryWindow(name: "Single"), "single-screen profile has only the primary NSWindow")
        let singleInitial = singleFrames.first { $0.runID == singleWindow.runIDForTesting && $0.frame.generation == 1 }
        XCTAssertEqual(singleInitial?.acceptedCount, 1)
        XCTAssertEqual(singleInitial?.frame, AcceptedFrame(generation: 1, modeChangeCount: 1, width: 64, height: 48, stride: 256))
        XCTAssertEqual(singleInitial?.fingerprint, 0xa7e57409c99a3b25)
        single.stop()
        XCTAssertTrue(spin { !single.hasSession && single.runState == .stopped })
        singleWindow.display.window.performClose(nil)

        // Two-screen profile: ANNOUNCE creates a real auxiliary NSWindow. Its native close leaves the reader and VMHost alive;
        // only after the native delegate returns does the test socket ask the existing VMHost writer for the causal next frame.
        let machine = try makeMachine(profile: .displayTwoScreensTest, vmhost: vmhost, root: root, name: "Product lifecycle")
        let center = MachineWindowCenter()
        defer {
            if machine.hasSession { machine.stop(); _ = spin { !machine.hasSession } }
            center.window(for: machine)?.display.window.close()
            let auxiliaryTitle = AppLocalization.format(
                "display.screen-title", defaultValue: "%@ — Display 1", arguments: ["Product lifecycle"])
            for window in NSApp.windows where window.title == auxiliaryTitle { window.close() }
        }
        machine.windowHost = center
        var frames: [SeenFrame] = []
        let lifecycleEvents = LifecycleEventLog()
        let retainedAnnouncementCallbacks = RetainedAnnouncementCallbacks()
        center.acceptedFrameObserverForTesting = { _, runID, screen, frame, count, fingerprint in
            frames.append(SeenFrame(runID: runID, frame: frame, acceptedCount: count, fingerprint: fingerprint))
        }
        center.lifecycleEventObserverForTesting = { _, runID, event in lifecycleEvents.append(runID: runID, event: event) }
        center.announcementCallbackQueuedObserverForTesting = { _, runID, callback in
            retainedAnnouncementCallbacks.retain(callback, for: runID)
        }
        var alertResponse: NSApplication.ModalResponse = .alertSecondButtonReturn
        var alertMessages: [String] = []
        center.closeAlertResponderForTesting = { alert in
            alertMessages.append(alert.messageText)
            if alert.messageText == AppLocalization.string(
                "display.machine-busy-alert", defaultValue: "Machine is busy with another operation") { return .alertFirstButtonReturn }
            return alertResponse
        }

        machine.start()
        XCTAssertTrue(spin { machine.runState == .running && center.window(for: machine) != nil })
        guard let firstWindow = center.window(for: machine) else { return XCTFail("product center did not open screen 0") }
        XCTAssertTrue(spin {
            frames.contains { $0.runID == firstWindow.runIDForTesting && $0.frame.generation == 1 && $0.fingerprint == 0xa7e57409c99a3b25 }
                && frames.contains { $0.runID == firstWindow.runIDForTesting && $0.frame.generation == 1 && $0.fingerprint == 0x9c1b4fa5897f2025 }
                && auxiliaryWindow(name: "Product lifecycle") != nil
        }, "both accepted initial frames and the ANNOUNCE-gated window must arrive")
        let firstPrimaryFrame = frames.first { $0.runID == firstWindow.runIDForTesting && $0.frame.generation == 1 && $0.fingerprint == 0xa7e57409c99a3b25 }
        let firstAuxiliaryFrame = frames.first { $0.runID == firstWindow.runIDForTesting && $0.frame.generation == 1 && $0.fingerprint == 0x9c1b4fa5897f2025 }
        XCTAssertEqual(firstPrimaryFrame?.acceptedCount, 1)
        XCTAssertEqual(firstPrimaryFrame?.frame, AcceptedFrame(generation: 1, modeChangeCount: 1, width: 64, height: 48, stride: 256))
        XCTAssertGreaterThanOrEqual(firstAuxiliaryFrame?.acceptedCount ?? 0, 1,
                                     "the accepted-frame count is cumulative and can include an identical republish")
        XCTAssertEqual(firstAuxiliaryFrame?.frame, AcceptedFrame(generation: 1, modeChangeCount: 1, width: 80, height: 60, stride: 320))
        XCTAssertTrue(firstWindow.display.window.isVisible)
        guard let firstAuxiliary = auxiliaryWindow(name: "Product lifecycle") else { return XCTFail("ANNOUNCE did not open screen 1") }
        XCTAssertNotEqual(firstWindow.display.window.windowNumber, firstAuxiliary.windowNumber)
        let firstPID = machine.processID
        XCTAssertTrue(processIsAlive(firstPID), "the real VMHost process is alive before auxiliary close")

        firstAuxiliary.performClose(nil)
        XCTAssertTrue(spin { !firstAuxiliary.isVisible })
        XCTAssertEqual(machine.runState, .running)
        XCTAssertTrue(machine.hasSession)
        XCTAssertEqual(machine.processID, firstPID)
        XCTAssertTrue(processIsAlive(machine.processID), "closing screen 1 does not terminate VMHost")
        XCTAssertNil(auxiliaryWindow(name: "Product lifecycle"), "screen 1 must not reopen in the same run")
        try trigger.triggerNextFrame()
        XCTAssertTrue(spin {
            frames.contains { $0.runID == firstWindow.runIDForTesting && $0.frame.generation == 2 && $0.fingerprint == 0xbcb18a7dde24a325 }
        }, "the normal product reader must accept screen-0 generation 2 after auxiliary willClose")
        XCTAssertNil(auxiliaryWindow(name: "Product lifecycle"), "a later screen-1 frame must not reopen the closed window")

        // If another operation owns the request slot, the production close policy refuses the close without sending STOP.
        machine.pause()
        XCTAssertTrue(machine.requestInFlight)
        firstWindow.display.window.performClose(nil)
        XCTAssertTrue(firstWindow.display.window.isVisible)
        XCTAssertTrue(machine.hasSession)
        XCTAssertEqual(machine.processID, firstPID)
        XCTAssertTrue(alertMessages.contains(AppLocalization.string(
            "display.machine-busy-alert", defaultValue: "Machine is busy with another operation")))
        XCTAssertTrue(spin { machine.runState == .paused && !machine.requestInFlight })
        machine.resume()
        XCTAssertTrue(spin { machine.runState == .running && !machine.requestInFlight })

        // Cancel runs through the same confirmation path and keeps the process, window and frame session alive.
        firstWindow.display.window.performClose(nil)
        XCTAssertTrue(firstWindow.display.window.isVisible)
        XCTAssertEqual(machine.runState, .running)
        XCTAssertTrue(machine.hasSession)
        XCTAssertEqual(machine.processID, firstPID)
        XCTAssertTrue(alertMessages.contains { $0.contains("Product lifecycle") })

        // A normal STOP ends the reader while preserving the stopped product window. Restart must replace it with a fresh run/window.
        machine.stop()
        XCTAssertTrue(spin { !machine.hasSession && machine.runState == .stopped })
        XCTAssertTrue(firstWindow.display.window.isVisible)
        XCTAssertTrue(firstWindow.isEnded)
        XCTAssertTrue(spin { lifecycleEvents.contains { $0.0 == firstWindow.runIDForTesting && isReaderDescriptorClosed($0.1) } }, "reader close callback must follow its owned close syscall")
        XCTAssertTrue(spin { lifecycleEvents.contains { $0.0 == firstWindow.runIDForTesting && isReaderThreadFinished($0.1) } }, "reader thread must finish")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == firstWindow.runIDForTesting && isInputDescriptorClosed($0.1) }, "input close callback must follow its owned close syscall")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == firstWindow.runIDForTesting && isInputShutdown($0.1) }, "controller must invoke input shutdown")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == firstWindow.runIDForTesting && isInputShutdownClosed($0.1) }, "input channel must be closed by the time shutdown returns")
        print("lifecycle STOP events: \(lifecycleEvents.events(for: firstWindow.runIDForTesting).map { String(describing: $0) })")
        guard let staleAnnouncement = retainedAnnouncementCallbacks.take(for: firstWindow.runIDForTesting) else {
            return XCTFail("the first run's actual queued ANNOUNCE callback was not retained")
        }
        staleAnnouncement()
        XCTAssertNil(auxiliaryWindow(name: "Product lifecycle"), "a retained ANNOUNCE callback from the ended run cannot reopen screen 1")
        machine.start()
        XCTAssertTrue(spin { machine.runState == .running && center.window(for: machine) !== firstWindow })
        guard let secondWindow = center.window(for: machine) else { return XCTFail("restart did not open a fresh product window") }
        XCTAssertTrue(spin {
            frames.contains { $0.runID == secondWindow.runIDForTesting && $0.frame.generation == 1 && $0.fingerprint == 0xa7e57409c99a3b25 }
                && auxiliaryWindow(name: "Product lifecycle") != nil
        })
        XCTAssertNotEqual(secondWindow.runIDForTesting, firstWindow.runIDForTesting, "each run has a fresh frame session identity")
        XCTAssertNotEqual(machine.processID, firstPID, "restart creates a new VMHost process")
        XCTAssertFalse(firstWindow.display.window.isVisible, "the ended window from the previous run is not revived")

        // Primary-first native close while screen 1 is visible: accepted response executes the existing STOP and window teardown path.
        guard let secondAuxiliary = auxiliaryWindow(name: "Product lifecycle") else { return XCTFail("second run did not announce screen 1") }
        alertResponse = .alertFirstButtonReturn
        secondWindow.display.window.performClose(nil)
        XCTAssertTrue(spin { !secondWindow.display.window.isVisible && !secondAuxiliary.isVisible })
        XCTAssertTrue(spin { !machine.hasSession && machine.runState == .stopped })
        XCTAssertEqual(machine.lastExit?.termination, .exited(0))
        XCTAssertTrue(spin { lifecycleEvents.contains { $0.0 == secondWindow.runIDForTesting && isReaderDescriptorClosed($0.1) } }, "primary close must close reader fd")
        XCTAssertTrue(spin { lifecycleEvents.contains { $0.0 == secondWindow.runIDForTesting && isReaderThreadFinished($0.1) } }, "primary close must join reader thread")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == secondWindow.runIDForTesting && isInputDescriptorClosed($0.1) }, "primary close must close input fd")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == secondWindow.runIDForTesting && isInputShutdown($0.1) }, "primary close must invoke input shutdown")
        XCTAssertTrue(lifecycleEvents.contains { $0.0 == secondWindow.runIDForTesting && isInputShutdownClosed($0.1) }, "primary close must leave input channel closed")
        print("lifecycle primary-close events: \(lifecycleEvents.events(for: secondWindow.runIDForTesting).map { String(describing: $0) })")
        XCTAssertNil(center.window(for: machine), "closed primary controller is removed from the product center")
        XCTAssertNil(auxiliaryWindow(name: "Product lifecycle"))
        XCTAssertTrue(alertMessages.filter { $0.contains("Product lifecycle") }.count >= 2, "cancel and confirm used the production alert decision point")
    }

    func testTwoRunningMachinesCloseAndReopenTabsWithoutReplacingTheirDisplays() throws {
        guard ProcessInfo.processInfo.environment["OD_RUN_PRODUCT_WINDOW_LIFECYCLE"] == "1" else {
            throw XCTSkip("opt-in native product lifecycle smoke")
        }
        guard let vmhost = vmhostPath() else { throw XCTSkip("od-vmhost is not built next to the tests") }
        do { _ = try MetalPresenter() } catch { throw XCTSkip("no Metal device: \(error)") }
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            "od-two-tab-lifecycle-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let center = MachineWindowCenter()
        let tabs = MachineTabWorkspace()
        center.tabWorkspace = tabs
        tabs.windowCenter = center
        let home = NSWindow(contentRect: NSRect(x: 100, y: 100, width: 820, height: 560),
                            styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        home.isReleasedWhenClosed = false
        home.contentView = NSView()
        tabs.registerWelcome(home, reopen: {})

        let first = try makeMachine(profile: .displayTestPattern, vmhost: vmhost, root: root, name: "First tab")
        let second = try makeMachine(profile: .displayTestPattern, vmhost: vmhost, root: root, name: "Second tab")
        first.windowHost = center
        second.windowHost = center
        defer {
            if first.hasSession { first.stop(); _ = spin { !first.hasSession } }
            if second.hasSession { second.stop(); _ = spin { !second.hasSession } }
            center.window(for: first)?.display.window.close()
            center.window(for: second)?.display.window.close()
            home.close()
        }

        first.start()
        XCTAssertTrue(spin { first.runState == .running && center.window(for: first) != nil })
        second.start()
        XCTAssertTrue(spin { second.runState == .running && center.window(for: second) != nil })
        guard let firstController = center.window(for: first), let secondController = center.window(for: second) else {
            return XCTFail("both machines should open a display controller")
        }
        let firstWindow = firstController.display.window
        let secondWindow = secondController.display.window
        let firstPID = first.processID
        let secondPID = second.processID
        XCTAssertNotEqual(firstPID, secondPID, "each machine owns one VMHost process")
        XCTAssertTrue(processIsAlive(firstPID))
        XCTAssertTrue(processIsAlive(secondPID))
        XCTAssertFalse(firstWindow.isVisible)
        XCTAssertTrue(secondWindow.isVisible)

        // AppKit's ordinary close action (Cmd+W) and the titlebar close affordance both hide a tab.
        secondWindow.performClose(nil)
        XCTAssertFalse(secondWindow.isVisible)
        XCTAssertTrue(firstWindow.isVisible, "closing the selected VM tab reveals the preceding tab")
        XCTAssertTrue(second.hasSession)
        XCTAssertTrue(processIsAlive(secondPID))
        XCTAssertTrue(center.window(for: second) === secondController)

        // Reopening reuses the same NSWindow, controller, frame reader and VMHost process.
        tabs.open(second)
        XCTAssertTrue(secondWindow.isVisible)
        XCTAssertTrue(center.window(for: second) === secondController)
        XCTAssertEqual(second.processID, secondPID)
        XCTAssertTrue(processIsAlive(secondPID))

        // The Home and detached VM can be visible together; the Home preview is non-interactive.
        tabs.activateWelcome(nextTo: secondWindow)
        tabs.detachTab(ObjectIdentifier(secondWindow), from: home)
        XCTAssertTrue(home.isVisible)
        XCTAssertTrue(secondWindow.isVisible)
        XCTAssertTrue(first.hasSession)
        XCTAssertTrue(second.hasSession)

        // An explicit resume selects its VM tab. A system-wake resume does not steal focus from Home.
        second.pause()
        XCTAssertTrue(spin { second.runState == .paused && !second.requestInFlight })
        tabs.activateWelcome(nextTo: secondWindow)
        XCTAssertTrue(home.isVisible)
        second.resume()
        XCTAssertTrue(spin { second.runState == .running && !second.requestInFlight && secondWindow.isVisible && !home.isVisible })
        second.pause()
        XCTAssertTrue(spin { second.runState == .paused && !second.requestInFlight })
        tabs.activateWelcome(nextTo: secondWindow)
        XCTAssertTrue(home.isVisible)
        second.resume(reason: .systemWake)
        XCTAssertTrue(spin { second.runState == .running && !second.requestInFlight })
        XCTAssertTrue(home.isVisible && !secondWindow.isVisible, "system wake must not select the VM tab")
    }
}


final class MachineWindowDisplayModeGateXCTests: XCTestCase {
    func testDynamicDisplayModeRequestGateTracksUnattendedInstallPhase() {
        func enabled(_ profile: MachineProfile?, mode: InstallMode = .unattended, status: InstallMachineStatus? = nil, phase: InstallPhase? = nil) -> Bool {
            MachineWindowModel.usesDynamicDisplayModeRequests(
                profile: profile, installMode: mode, installStatus: status, liveInstallPhase: phase)
        }

        XCTAssertFalse(enabled(.displayTestPattern))
        XCTAssertFalse(enabled(.windowsX64, status: .installing(restarts: 0)))
        XCTAssertFalse(enabled(.windowsX64, phase: .installing))
        XCTAssertTrue(enabled(.windowsX64, mode: .manual, status: .manualInstalling, phase: .installing))
        XCTAssertTrue(enabled(.windowsX64, status: .installed))
        XCTAssertTrue(enabled(.windowsX64))
        XCTAssertTrue(enabled(.windowsX64, mode: .manual, status: .manualInstalling))

        XCTAssertEqual(MachineWindowModel.displayModeRequest(drawableWidth: 1600, drawableHeight: 900),
                       DisplayModeRequest(width: 1600, height: 900))
        XCTAssertEqual(MachineWindowModel.displayModeRequest(drawableWidth: 6000, drawableHeight: 3000),
                       DisplayModeRequest(width: 4096, height: 2048))
        XCTAssertNil(MachineWindowModel.displayModeRequest(drawableWidth: 0, drawableHeight: 900))
    }
}
