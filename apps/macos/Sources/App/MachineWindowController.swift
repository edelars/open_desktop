import AppKit
import CryptoKit
import Foundation
import ODDisplay
import ODShared
import ODLocalization

enum MachineWindowLifecycleTestEvent {
    case frameReaderThreadFinished
    case frameReaderDescriptorClosed
    case inputShutdown(phase: InputPhase?)
    case inputDescriptorClosed
}

struct MachineWindowTestObservers {
    var lifecycleEvent: ((UUID, MachineWindowLifecycleTestEvent) -> Void)?
    var announcementCallbackQueued: ((UUID, @escaping () -> Void) -> Void)?
}

// The machine window inside the application (S11-10). On `running` the application opens a window for the machine: a reader of
// frame transport v3 on `--display-fd 5` (ODShared `FrameReader`, own thread), the input channel on `--input-fd 4` (`InputChannelUI`),
// and `DisplayWindow` with `MetalPresenter` from the target ODDisplay (the same code as the smoke viewer, which is not copied).
//
// The order of `running` (control, descriptor 3) and the first `ANNOUNCE` (frames, descriptor 5) is not defined by CONTROL_PROTOCOL_V2.md
// (section 13, item 11). This file does not depend on it: the window opens on `running`, the reader sends its `HELLO` then, and until
// the `ANNOUNCE` arrives (or the 10 s limit ends) the window says "Нет сигнала". VMHost reads the `HELLO` only after `START`.
//
// S10-15: one machine owns one frame session/reader. Screen 1 gets an auxiliary window and presenter only after its ANNOUNCE;
// closing it detaches that presenter while the reader keeps validating the hidden screen. Input and cursor remain on screen 0.
// The state of the machine comes from `MachineController` (the events of VMHost); the window never decides it.
// Everything except the reader thread runs on the main thread.

// MARK: reader thread

/// Owns one `FrameReader` per run; routes each screen on the reader thread into that screen's presenter and publishes state by screen ID.
/// Shared-memory pointers never leave a reader copy callback. The reader tears down mappings and the socket on its own thread.
final class MachineFrameSession {
    private let reader: FrameReader
    private let lock = NSLock()
    private var presenters: [Int: MetalPresenter]
    private var replayRequested = Set<Int>()
    private var stopFlag = false
    let runID: UUID
    /// Optional test observation of a frame accepted by this reader. The digest is computed inside the valid copy callback, but only when
    /// an observer is installed; regular app runs pay no hashing cost.
    private let acceptedFrameObserver: ((UUID, Int, AcceptedFrame, Int, UInt64) -> Void)?
    private let acceptedSHAObserver: ((UUID, Int, AcceptedFrame, String) -> Void)?
    private let readerStoppedObserver: ((UUID) -> Void)?
    private var observedReaderThread: Thread?
    /// Per-screen callbacks are delivered on the main thread and carry the immutable run identity.
    var onScreenAnnounced: ((UUID, Int) -> Void)?
    var onUpdate: ((UUID, Int, FrameReaderState, ShownFrame?) -> Void)?
    var onAnnouncementCallbackQueued: ((UUID, @escaping () -> Void) -> Void)?

    static let announceTimeoutMs: UInt64 = 10_000

    /// Takes ownership of `fd`.
    init(
        fd: Int32, presenter: MetalPresenter, runID: UUID = UUID(), protocolVersion: UInt16 = 3,
        acceptedFrameObserver: ((UUID, Int, AcceptedFrame, Int, UInt64) -> Void)? = nil,
        acceptedSHAObserver: ((UUID, Int, AcceptedFrame, String) -> Void)? = nil,
        readerStoppedObserver: ((UUID) -> Void)? = nil,
        readerDescriptorClosedObserver: (() -> Void)? = nil
    ) {
        reader = FrameReader(fd: fd, protocolVersion: protocolVersion)
        reader.descriptorClosedObserverForTesting = readerDescriptorClosedObserver
        presenters = [0: presenter]
        self.runID = runID
        self.acceptedFrameObserver = acceptedFrameObserver
        self.acceptedSHAObserver = acceptedSHAObserver
        self.readerStoppedObserver = readerStoppedObserver
    }

    private static func fingerprint(_ bytes: UnsafeRawBufferPointer) -> UInt64 {
        var value: UInt64 = 14_695_981_039_346_656_037
        for byte in bytes {
            value ^= UInt64(byte)
            value = value &* 1_099_511_628_211
        }
        return value
    }

    /// Called on the main thread after screen 1's ANNOUNCE creates its auxiliary window.
    func attachPresenter(_ presenter: MetalPresenter, screen: Int, runID callbackRunID: UUID) {
        guard screen == 1, callbackRunID == runID else { return }
        lock.lock()
        presenters[screen] = presenter
        replayRequested.insert(screen)
        lock.unlock()
    }

    /// Detaching the auxiliary presenter does not stop the reader: it continues validating the screen's protocol traffic.
    func detachPresenter(screen: Int, runID callbackRunID: UUID) {
        guard screen == 1, callbackRunID == runID else { return }
        lock.lock()
        presenters[screen] = nil
        replayRequested.remove(screen)
        lock.unlock()
    }

    func clearPresenter(screen: Int) {
        currentPresenter(screen)?.clear()
    }

    private func currentPresenter(_ screen: Int) -> MetalPresenter? {
        lock.lock()
        defer { lock.unlock() }
        return presenters[screen]
    }

    private func takeReplayRequests() -> Set<Int> {
        lock.lock()
        defer { lock.unlock() }
        let result = replayRequested
        replayRequested.removeAll()
        return result
    }

    func requestDisplayMode(_ request: DisplayModeRequest) {
        _ = reader.requestDisplayMode(request)
    }

    func start() {
        let thread = Thread { [self] in
            reader.start(announceTimeoutMs: MachineFrameSession.announceTimeoutMs)
            loop()
            guard let readerStoppedObserver else { return }
            DispatchQueue.main.async { [weak self] in
                self?.notifyReaderThreadStopped(observer: readerStoppedObserver)
            }
        }
        if readerStoppedObserver != nil { observedReaderThread = thread }
        thread.start()
    }

    private func notifyReaderThreadStopped(observer: @escaping (UUID) -> Void) {
        guard let thread = observedReaderThread else { return }
        guard thread.isFinished else {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.001) { [weak self] in
                self?.notifyReaderThreadStopped(observer: observer)
            }
            return
        }
        observedReaderThread = nil
        observer(runID)
    }

    /// The thread ends within one pump (100 ms) and closes the socket: VMHost sees EOF on the frame link.
    func stop() {
        lock.lock()
        stopFlag = true
        lock.unlock()
    }

    private var isStopRequested: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopFlag
    }

    private func loop() {
        var publishedStates: [Int: FrameReaderState] = [:]
        var publishedShown: [Int: ShownFrame] = [:]
        var publishedCounts: [Int: Int] = [:]
        var publishedCursorCount = -1
        var announcedScreen1 = false
        while !isStopRequested {
            let beforeCounts = reader.screens.map(\.acceptedCount)
            let beforeCursorCount = reader.primary?.cursorAcceptedCount ?? 0
            var uploaded = Set<Int>()
            var cursorUploaded = false
            var copiedFrames: [Int: (frame: AcceptedFrame, fingerprint: UInt64, sha256: String?)] = [:]
            func upload(screen: Int, pixels: UnsafeRawPointer, frame: AcceptedFrame, presenter: MetalPresenter) -> Bool {
                let staged = presenter.upload(pixels: pixels, frame: frame)
                if staged, acceptedFrameObserver != nil || acceptedSHAObserver != nil {
                    let bytes = UnsafeRawBufferPointer(start: pixels, count: frame.stride * frame.height)
                    let fingerprint = acceptedFrameObserver == nil ? 0 : Self.fingerprint(bytes)
                    let digest = acceptedSHAObserver.map { _ in SHA256.hash(data: Data(bytes)).map { String(format: "%02x", $0) }.joined() }
                    copiedFrames[screen] = (frame, fingerprint, digest)
                }
                return staged
            }
            _ = reader.pump(
                timeoutMs: 100,
                copy: { screen, pixels, frame in
                    guard let presenter = currentPresenter(screen) else { return false }
                    let staged = upload(screen: screen, pixels: pixels, frame: frame, presenter: presenter)
                    if staged { uploaded.insert(screen) }
                    return staged
                },
                cursorCopy: { pixels, cursor in
                    cursorUploaded = true
                    return currentPresenter(0)?.uploadCursor(pixels: pixels, cursor: cursor) ?? false
                })

            let replayScreens = takeReplayRequests()
            for screen in replayScreens {
                _ = reader.replayLatestFrame(screen: screen) { screen, pixels, frame in
                    guard let presenter = currentPresenter(screen) else { return false }
                    let staged = upload(screen: screen, pixels: pixels, frame: frame, presenter: presenter)
                    if staged { uploaded.insert(screen) }
                    return staged
                }
            }

            if let primary = reader.primary {
                if primary.cursorAcceptedCount != beforeCursorCount {
                    currentPresenter(0)?.commitCursor(primary.cursor)
                } else if cursorUploaded {
                    currentPresenter(0)?.discardCursor()
                }
            }

            for screen in reader.screens.indices where reader.screens[screen].announced {
                guard let presenter = currentPresenter(screen) else { continue }
                if reader.screens[screen].acceptedCount != (beforeCounts.indices.contains(screen) ? beforeCounts[screen] : 0) {
                    presenter.commit()
                    if let observer = acceptedFrameObserver,
                       let accepted = reader.screens[screen].lastFrame,
                       let copied = copiedFrames[screen], copied.frame.generation == accepted.generation {
                        let acceptedCount = reader.screens[screen].acceptedCount
                        let runID = runID
                        let fingerprint = copied.fingerprint
                        DispatchQueue.main.async {
                            observer(runID, screen, accepted, acceptedCount, fingerprint)
                        }
                    }
                    if let observer = acceptedSHAObserver,
                       let accepted = reader.screens[screen].lastFrame,
                       let copied = copiedFrames[screen], copied.frame.generation == accepted.generation,
                       let digest = copied.sha256 {
                        let runID = runID
                        DispatchQueue.main.async { observer(runID, screen, accepted, digest) }
                    }
                } else if uploaded.contains(screen) {
                    presenter.discard()
                }
                if reader.windowState(screen: screen) != .showing { presenter.clear() }
            }

            if reader.isTerminal {
                for screen in 0...1 { currentPresenter(screen)?.clear() }
                currentPresenter(0)?.commitCursor(nil)
            }

            if !announcedScreen1, reader.screens.indices.contains(1), reader.screens[1].announced {
                announcedScreen1 = true
                let runID = runID
                let callback: () -> Void = { [weak self] in
                    guard let self else { return }
                    self.onScreenAnnounced?(runID, 1)
                }
                onAnnouncementCallbackQueued?(runID, callback)
                DispatchQueue.main.async(execute: callback)
            }

            for screen in 0...1 {
                if screen == 1 && (!announcedScreen1 || !reader.screens.indices.contains(1) || !reader.screens[1].announced) {
                    continue
                }
                let state = reader.windowState(screen: screen)
                var shown: ShownFrame?
                if screen < reader.screens.count, reader.screens[screen].state == .showing,
                   let frame = reader.screens[screen].lastFrame {
                    shown = ShownFrame(width: frame.width, height: frame.height, modeChangeCount: frame.modeChangeCount)
                }
                let count = screen < reader.screens.count ? reader.screens[screen].acceptedCount : 0
                let cursorChanged = screen == 0 && publishedCursorCount != (reader.primary?.cursorAcceptedCount ?? 0)
                if publishedStates[screen] != state || publishedShown[screen] != shown || publishedCounts[screen] != count || cursorChanged {
                    publishedStates[screen] = state
                    if let shown { publishedShown[screen] = shown } else { publishedShown.removeValue(forKey: screen) }
                    publishedCounts[screen] = count
                    if screen == 0 { publishedCursorCount = reader.primary?.cursorAcceptedCount ?? 0 }
                    let runID = runID
                    DispatchQueue.main.async { [weak self] in self?.onUpdate?(runID, screen, state, shown) }
                }
            }
            if reader.isTerminal { break }
        }
        reader.teardown()
    }
}

// MARK: window

final class MachineWindowController: NSObject, NSWindowDelegate {
    let machine: MachineController
    let display: DisplayWindow
    private weak var center: MachineWindowCenter?
    private let frames: MachineFrameSession
    private let runID: UUID
    private let closeAlertResponder: ((NSAlert) -> NSApplication.ModalResponse)?
    private let testObservers: MachineWindowTestObservers
    private let input: InputChannelUI?
    private let profileText: String?
    private var screenCoordinator: MachineScreenCoordinator!
    private var auxiliaryWindow: MachineAuxiliaryWindowController?
    private var closed = false
    private var displayModeUpdateScheduled = false
    private var lastRequestedDisplayMode: DisplayModeRequest?

    private(set) var runState: MachineRunState
    private(set) var frameState: FrameReaderState = .connecting
    private(set) var capture = InputCaptureModel()
    /// The run of this window is over (`stopped`): the window stays and says so; a new run opens a new window.
    private(set) var isEnded = false

    var scaling: WindowScaling { WindowScaling(display.mode) }
    var runIDForTesting: UUID { runID }
    var isCaptured: Bool { capture.isCaptured }

    /// Takes ownership of both descriptors (also when it throws). `frame` is the frame of the window of an earlier run, if any.
    init(
        machine: MachineController, displayFD: Int32, inputFD: Int32?, center: MachineWindowCenter, frame: NSRect?,
        acceptedFrameObserver: ((UUID, Int, AcceptedFrame, Int, UInt64) -> Void)? = nil,
        acceptedSHAObserver: ((UUID, Int, AcceptedFrame, String) -> Void)? = nil,
        closeAlertResponder: ((NSAlert) -> NSApplication.ModalResponse)? = nil,
        testObservers: MachineWindowTestObservers = MachineWindowTestObservers()
    ) throws {
        self.machine = machine
        self.center = center
        self.closeAlertResponder = closeAlertResponder
        self.testObservers = testObservers
        runState = machine.runState
        runID = UUID()
        profileText = machine.config.map { MachinePresentation.profileText($0.machineProfile) }
        let presenter: MetalPresenter
        do {
            presenter = try MetalPresenter()
        } catch {
            Darwin.close(displayFD)
            if let inputFD { Darwin.close(inputFD) }
            throw error
        }
        // The channel closes the descriptor itself when it cannot be configured; the window then has no input.
        let lifecycleRunID = runID
        let channel = inputFD.flatMap { descriptor in
            try? InputChannelUI(fd: descriptor, protocolVersion: 2, descriptorClosedObserverForTesting: testObservers.lifecycleEvent.map { observer in
                { observer(lifecycleRunID, .inputDescriptorClosed) }
            })
        }
        input = channel
        display = DisplayWindow(
            presenter: presenter, title: machine.displayName, contentSize: NSSize(width: 800, height: 600), mode: .fit, input: channel,
            localize: { AppLocalization.string($0, defaultValue: $1) })
        display.avoidsHiddenRendering = true
        frames = MachineFrameSession(
            fd: displayFD, presenter: presenter, runID: runID,
            protocolVersion: Self.usesDynamicDisplayModeRequests(for: machine) ? 4 : 3,
            acceptedFrameObserver: acceptedFrameObserver,
            acceptedSHAObserver: acceptedSHAObserver, readerStoppedObserver: testObservers.lifecycleEvent.map { observer in
                { callbackRunID in
                    observer(callbackRunID, .frameReaderThreadFinished)
                }
            },
            readerDescriptorClosedObserver: testObservers.lifecycleEvent.map { observer in
                { observer(lifecycleRunID, .frameReaderDescriptorClosed) }
                }
            )
        super.init()
        let sessionRunID = self.runID
        screenCoordinator = MachineScreenCoordinator(runID: runID, sinks: .init(
            openAuxiliary: { [weak self] callbackRunID in self?.openAuxiliaryWindow(runID: callbackRunID) },
            updateWindow: { [weak self] screen, state, shown in self?.updateScreen(screen, state: state, shown: shown) },
            clearPresenter: { [weak self] screen in self?.frames.clearPresenter(screen: screen) },
            detachPresenter: { [weak self] screen in self?.frames.detachPresenter(screen: screen, runID: sessionRunID) },
            closeAuxiliary: { [weak self] in self?.closeAuxiliaryProgrammatically() },
            stopMachine: { [weak self] in self?.machine.stop() },
            teardownPrimarySession: { [weak self] in
                guard let self else { return }
                self.tearDownChannels()
            }))
        display.onFileDrop = { [weak self] urls, perform in
            guard let self, !self.isEnded else { return false }
            if perform { return self.machine.acceptFiles(urls) }
            let accepted = self.machine.mayAcceptFiles(urls)
            if !accepted { self.machine.showFileDropRejected() }
            return accepted
        }
        let window = display.window
        window.delegate = self
        window.collectionBehavior.insert(.fullScreenPrimary)
        if let frame { window.setFrame(frame, display: false) }
        let profile = profileText
        display.inputTextFormatter = { [weak machine] in MachineWindowModel.subtitle(input: $0, profile: profile, install: machine?.installBadgeText) }
        machine.onInstallPhaseChange = { [weak self] in self?.refreshInstallBadge() }
        display.onInputChange = { [weak self] in self?.inputChanged() }
        display.clickCaptureHandler = { [weak self] in
            guard let self, MachineWindowModel.capturesByClick(profile: self.machine.config?.machineProfile), self.canCapture else { return false }
            self.toggleCapture()
            return self.isCaptured
        }
        display.keyChordHandler = { [weak self] keyCode, flags in
            guard let self else { return false }
            let chord = CaptureChord.toggle.matches(
                keyCode: keyCode, control: flags.contains(.control), option: flags.contains(.option),
                command: flags.contains(.command), shift: flags.contains(.shift))
            if chord { self.toggleCapture() }
            return chord
        }
        // The subtitle also without a channel.
        if channel == nil { window.subtitle = MachineWindowModel.subtitle(input: nil, profile: profile) }
        frames.onScreenAnnounced = { [weak self] callbackRunID, screen in
            self?.screenCoordinator.announced(screen: screen, runID: callbackRunID)
        }
        frames.onAnnouncementCallbackQueued = testObservers.announcementCallbackQueued
        frames.onUpdate = { [weak self] callbackRunID, screen, state, shown in
            guard let self else { return }
            self.screenCoordinator.update(screen: screen, state: state, shown: shown, runID: callbackRunID)
        }
        apply()
        display.show()
        if Self.usesDynamicDisplayModeRequests(for: machine) {
            lastRequestedDisplayMode = MachineWindowModel.displayModeRequest(
                drawableWidth: display.benchmarkGeometry.physicalWidth, drawableHeight: display.benchmarkGeometry.physicalHeight)
        }
        channel?.start()
        frames.start()
    }

    // MARK: state

    /// A state of the machine from the controller (events of VMHost).
    func machineStateChanged(_ state: MachineRunState) {
        guard !closed else { return }
        runState = state
        if state == .stopped || state == .failed { endRun() }
        apply()
        auxiliaryWindow?.machineStateChanged(state)
    }

    private func updateScreen(_ screen: Int, state: FrameReaderState, shown: ShownFrame?) {
        guard !closed else { return }
        if screen == 0 {
            let stateChanged = frameState != state
            frameState = state
            display.update(state: state, detail: nil, shown: shown)
            if stateChanged { apply() }
        } else if screen == 1 {
            auxiliaryWindow?.readerUpdated(state: state, shown: shown, runID: runID)
        }
    }

    private func openAuxiliaryWindow(runID callbackRunID: UUID) {
        guard callbackRunID == runID, !closed, !isEnded, auxiliaryWindow == nil else { return }
        do {
            let presenter = try MetalPresenter()
            let auxiliary = MachineAuxiliaryWindowController(
                machine: machine, presenter: presenter, runID: runID,
                onClose: { [weak self] closedRunID in
                    guard let self else { return }
                    self.screenCoordinator.auxiliaryWindowClosed(runID: closedRunID)
                    if self.auxiliaryWindow?.runID == closedRunID { self.auxiliaryWindow = nil }
                })
            auxiliaryWindow = auxiliary
            frames.attachPresenter(presenter, screen: 1, runID: runID)
            auxiliary.show()
            auxiliary.machineStateChanged(runState)
        } catch {
            FileHandle.standardError.write(Data("OpenDesktop: окно экрана 1 не открыто: \(error)\n".utf8))
        }
    }

    private func closeAuxiliaryProgrammatically() {
        let auxiliary = auxiliaryWindow
        auxiliaryWindow = nil
        auxiliary?.closeWithoutQuestion()
    }

    /// Redraws the window for the current machine state, reader state and capture.
    private func apply() {
        capture.enforce(canCapture: canCapture)
        display.setOverlay(MachineWindowModel.overlay(run: runState, frame: frameState, endReason: machine.crashText, guestScreen: guestScreenOverlay))
        applyCapture()
    }

    private var canCapture: Bool {
        InputCaptureModel.canCapture(run: runState, windowIsKey: display.window.isKeyWindow, input: display.inputPhase)
    }

    private func applyCapture() {
        display.setInputCaptured(capture.isCaptured)
        display.hidesHostCursor = capture.isCaptured
        display.window.title = MachineWindowModel.title(name: machine.displayName, run: runState, captured: capture.isCaptured)
        center?.windowTitleChanged(self)
    }

    /// Profile 128 only: the "no signal" text names the guest screen.
    private var guestScreenOverlay: Bool { machine.config?.machineProfile == .windowsX64 }

    /// Profile 128: the phase badge of the subtitle follows `INSTALL_PHASE` (the other parts of the subtitle are as the input channel says).
    private func refreshInstallBadge() {
        guard !closed else { return }
        display.window.subtitle = MachineWindowModel.subtitle(input: display.inputPhase, profile: profileText, install: machine.installBadgeText)
    }

    private func inputChanged() {
        guard !closed else { return }
        capture.enforce(canCapture: canCapture)
        applyCapture()
    }

    /// The process is gone: the window keeps its last text, the reader and the input channel are closed.
    private func endRun() {
        guard !isEnded else { return }
        isEnded = true
        capture.release()
        screenCoordinator.endSession(runID: runID)
        tearDownChannels()
        auxiliaryWindow?.machineStateChanged(runState)
    }

    private func tearDownChannels() {
        frames.stop()
        display.tearDownInput()
        testObservers.lifecycleEvent?(runID, .inputShutdown(phase: display.inputPhase))
    }

    // MARK: menu actions

    func toggleCapture() {
        capture.toggle(canCapture: canCapture)
        applyCapture()
    }

    /// Closing a tab removes only its window from the visible workspace. The frame reader and
    /// VMHost remain alive so the same display can be reopened without replacing its channel.
    func releaseInputForTabClose() {
        capture.release()
        applyCapture()
    }

    func setScaling(_ scaling: WindowScaling) {
        display.mode = scaling.presentMode
        center?.changed()
    }

    func toggleFullScreen() { display.window.toggleFullScreen(nil) }

    var canSendCtrlAltDelete: Bool {
        MachineWindowModel.canSendCtrlAltDelete(profile: machine.config?.machineProfile, captured: capture.isCaptured, run: runState, input: display.inputPhase)
    }

    func sendCtrlAltDelete() { if canSendCtrlAltDelete { display.sendCtrlAltDelete() } }

    /// S11-12: the displays changed. A window on a display that is gone moves to the primary one (`WindowPlacement`); a window in full screen
    /// is the system's to place. Then the drawable and the viewport are rebuilt by the code of S10-11. The number of the guest's screens
    /// does not change by this.
    func screenParametersChanged() {
        guard !closed else { return }
        let window = display.window
        let screens = NSScreen.screens
        if !window.styleMask.contains(.fullScreen), let primary = screens.first?.visibleFrame {
            let target = WindowPlacement.adjusted(window.frame, visibleFrames: screens.map(\.visibleFrame), primary: primary)
            if target != window.frame { window.setFrame(target, display: true) }
        }
        display.screenParametersChanged()
        auxiliaryWindow?.screenParametersChanged()
    }

    /// Closes without asking (a new run replaces this window, or the application ends).
    func closeWithoutQuestion() {
        endRun()
        display.window.delegate = nil
        willClose()
        display.window.close()
    }

    // MARK: NSWindowDelegate

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        if center?.tabWorkspace?.closeMachineWindowFromAppKit(sender) == true { return false }
        switch MachineWindowModel.closePolicy(run: runState, hasSession: machine.hasSession, canStop: machine.allows(.stop)) {
        case .closeNow:
            return true
        case .confirmStop:
            let alert = NSAlert()
            alert.messageText = AppLocalization.format(
                "display.close-stop-title", defaultValue: "Close the window and stop machine “%@”?", arguments: [machine.displayName])
            alert.informativeText = AppLocalization.string(
                "display.close-stop-description",
                defaultValue: "You cannot reopen the machine window until the next launch because frames are provided only once per run. The machine will receive a stop command.")
            alert.alertStyle = .warning
            alert.addButton(withTitle: AppLocalization.string("display.stop-and-close", defaultValue: "Stop and Close"))
            alert.addButton(withTitle: AppLocalization.string("display.cancel", defaultValue: "Cancel"))
            let response = closeAlertResponder?(alert) ?? alert.runModal()
            guard response == .alertFirstButtonReturn else { return false }
            // The state may have changed while the question was open: the stop is repeated only if it is still allowed.
            guard machine.allows(.stop) else { return false }
            screenCoordinator.confirmedPrimaryClose(runID: runID)
            return true
        case .refuse:
            let alert = NSAlert()
            alert.messageText = AppLocalization.string("display.machine-busy-alert", defaultValue: "Machine is busy with another operation")
            alert.informativeText = AppLocalization.string("display.machine-busy-description", defaultValue: "It cannot be stopped now. Try closing again in a second.")
            alert.alertStyle = .informational
            alert.addButton(withTitle: AppLocalization.string("display.ok", defaultValue: "OK"))
            _ = closeAlertResponder?(alert) ?? alert.runModal()
            return false
        }
    }

    func windowWillClose(_ notification: Notification) { willClose() }

    private func willClose() {
        guard !closed else { return }
        closed = true
        capture.release()
        display.setInputCaptured(false)
        display.hidesHostCursor = false
        screenCoordinator.primaryWindowClosed(runID: runID)
        center?.windowClosed(self)
    }

    func windowDidResize(_ notification: Notification) {
        guard display.window.inLiveResize == false else { return }
        scheduleDisplayModeUpdate()
    }

    func windowDidEndLiveResize(_ notification: Notification) {
        scheduleDisplayModeUpdate()
    }

    func windowDidChangeBackingProperties(_ notification: Notification) {
        scheduleDisplayModeUpdate()
    }

    private func scheduleDisplayModeUpdate() {
        guard Self.usesDynamicDisplayModeRequests(for: machine), !closed, !isEnded, !displayModeUpdateScheduled else { return }
        displayModeUpdateScheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.displayModeUpdateScheduled = false
            guard !self.closed, !self.isEnded else { return }
            let geometry = self.display.benchmarkGeometry
            guard let request = MachineWindowModel.displayModeRequest(drawableWidth: geometry.physicalWidth, drawableHeight: geometry.physicalHeight),
                  request != self.lastRequestedDisplayMode else { return }
            self.lastRequestedDisplayMode = request
            self.frames.requestDisplayMode(request)
        }
    }

    private static func usesDynamicDisplayModeRequests(for machine: MachineController) -> Bool {
        MachineWindowModel.usesDynamicDisplayModeRequests(
            profile: machine.config?.machineProfile, installMode: machine.installMode, installStatus: machine.installStatus,
            liveInstallPhase: machine.installPhase.flatMap { InstallPhase(rawValue: $0.phase) })
    }


    func windowDidBecomeKey(_ notification: Notification) {
        center?.windowBecameKey(self)
        apply()
    }

    func windowDidResignKey(_ notification: Notification) {
        center?.windowResignedKey(self)
        // Not key any more: the capture ends (the cursor is visible again, the guest gets FOCUS LOST).
        capture.enforce(canCapture: false)
        applyCapture()
    }

    func windowDidMiniaturize(_ notification: Notification) {
        capture.enforce(canCapture: false)
        applyCapture()
    }
}

/// Screen 1 is only a window/presenter. It deliberately owns no VMHost, frame reader, input channel, or control session.
private final class MachineAuxiliaryWindowController: NSObject, NSWindowDelegate {
    let runID: UUID
    let display: DisplayWindow
    private let machine: MachineController
    private let onClose: (UUID) -> Void
    private var runState: MachineRunState
    private var frameState: FrameReaderState = .connecting
    private var closed = false

    init(machine: MachineController, presenter: MetalPresenter, runID: UUID, onClose: @escaping (UUID) -> Void) {
        self.machine = machine
        self.runID = runID
        self.onClose = onClose
        runState = machine.runState
        display = DisplayWindow(
            presenter: presenter,
            title: AppLocalization.format("display.screen-title", defaultValue: "%@ — Display 1", arguments: [machine.displayName]),
            contentSize: NSSize(width: 800, height: 600), mode: .fit,
            localize: { AppLocalization.string($0, defaultValue: $1) })
        display.avoidsHiddenRendering = true
        super.init()
        display.window.delegate = self
        display.window.tabbingMode = .disallowed
        display.window.collectionBehavior.insert(.fullScreenPrimary)
        display.update(state: frameState, detail: nil, shown: nil)
        display.setOverlay(MachineWindowModel.overlay(run: runState, frame: frameState, endReason: machine.crashText))
    }

    func show() { display.show() }

    func readerUpdated(state: FrameReaderState, shown: ShownFrame?, runID callbackRunID: UUID) {
        guard !closed, callbackRunID == runID else { return }
        frameState = state
        display.update(state: state, detail: nil, shown: shown)
        display.setOverlay(MachineWindowModel.overlay(run: runState, frame: state, endReason: machine.crashText))
    }

    func machineStateChanged(_ state: MachineRunState) {
        guard !closed else { return }
        runState = state
        display.setOverlay(MachineWindowModel.overlay(run: state, frame: frameState, endReason: machine.crashText))
    }

    func screenParametersChanged() {
        guard !closed else { return }
        let window = display.window
        let screens = NSScreen.screens
        if !window.styleMask.contains(.fullScreen), let primary = screens.first?.visibleFrame {
            let target = WindowPlacement.adjusted(window.frame, visibleFrames: screens.map(\.visibleFrame), primary: primary)
            if target != window.frame { window.setFrame(target, display: true) }
        }
        display.screenParametersChanged()
    }

    func closeWithoutQuestion() {
        guard !closed else { return }
        closed = true
        display.window.delegate = nil
        display.window.close()
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool { true }

    func windowWillClose(_ notification: Notification) {
        guard !closed else { return }
        closed = true
        onClose(runID)
    }
}

// MARK: center

/// All machine windows of the application, the target of the menus "Вид" and "Машина". The controller of a machine tells it every state.
final class MachineWindowCenter: NSObject, ObservableObject, MachineWindowHost {
    /// The machine window that is key, if the key window is one.
    @Published private(set) var active: MachineWindowController?
    private var windows: [String: MachineWindowController] = [:]
    weak var tabWorkspace: MachineTabWorkspace?
    var managedWindows: [NSWindow] { windows.values.map { $0.display.window } }
    func closeUnlistedWindows(keeping ids: Set<String>) {
        for controller in Array(windows.values) where !ids.contains(controller.machine.id) && !controller.machine.hasSession {
            controller.closeWithoutQuestion()
        }
    }

    /// Test-only seams for the real product controller path; nil in the application.
    var acceptedFrameObserverForTesting: ((MachineController, UUID, Int, AcceptedFrame, Int, UInt64) -> Void)?
    var acceptedFrameSHAObserverForTesting: ((MachineController, UUID, Int, AcceptedFrame, String) -> Void)?
    var closeAlertResponderForTesting: ((NSAlert) -> NSApplication.ModalResponse)?
    var lifecycleEventObserverForTesting: ((MachineController, UUID, MachineWindowLifecycleTestEvent) -> Void)?
    var announcementCallbackQueuedObserverForTesting: ((MachineController, UUID, @escaping () -> Void) -> Void)?

    /// A machine window is a window that exists and has not ended its run.
    func window(for machine: MachineController) -> MachineWindowController? { windows[machine.id] }
    func controller(for window: NSWindow) -> MachineWindowController? {
        windows.values.first { $0.display.window === window }
    }

    func machine(_ machine: MachineController, didChange state: MachineRunState) {
        let existing = windows[machine.id]
        if let existing, !existing.isEnded {
            existing.machineStateChanged(state)
            if MachineWindowModel.shouldSelectTabAfterTransition(to: state, reason: machine.stateChangeReason) {
                tabWorkspace?.activateMachineWindow(existing.display.window)
            }
            return
        }
        guard state == .running else {
            existing?.machineStateChanged(state)
            return
        }
        open(for: machine, replacing: existing)
    }

    private func open(for machine: MachineController, replacing old: MachineWindowController?) {
        let channels = machine.takeDisplayChannels()
        guard let displayFD = channels.display else {
            if let input = channels.input { Darwin.close(input) }
            return
        }
        do {
            let observer: ((UUID, Int, AcceptedFrame, Int, UInt64) -> Void)?
            if acceptedFrameObserverForTesting != nil {
                observer = { [weak self, weak machine] runID, screen, frame, count, fingerprint in
                    guard let self, let machine else { return }
                    self.acceptedFrameObserverForTesting?(machine, runID, screen, frame, count, fingerprint)
                }
            } else {
                observer = nil
            }
            let shaObserver: ((UUID, Int, AcceptedFrame, String) -> Void)? = acceptedFrameSHAObserverForTesting.map { _ in
                { [weak self, weak machine] runID, screen, frame, digest in
                    guard let self, let machine else { return }
                    self.acceptedFrameSHAObserverForTesting?(machine, runID, screen, frame, digest)
                }
            }
            var testObservers = MachineWindowTestObservers()
            if lifecycleEventObserverForTesting != nil {
                testObservers.lifecycleEvent = { [weak self, weak machine] runID, event in
                    guard let self, let machine else { return }
                    self.lifecycleEventObserverForTesting?(machine, runID, event)
                }
            }
            if announcementCallbackQueuedObserverForTesting != nil {
                testObservers.announcementCallbackQueued = { [weak self, weak machine] runID, callback in
                    guard let self, let machine else { return }
                    self.announcementCallbackQueuedObserverForTesting?(machine, runID, callback)
                }
            }
            let created = try MachineWindowController(
                machine: machine, displayFD: displayFD, inputFD: channels.input, center: self, frame: old?.display.window.frame,
                acceptedFrameObserver: observer, acceptedSHAObserver: shaObserver,
                closeAlertResponder: closeAlertResponderForTesting, testObservers: testObservers)
            windows[machine.id] = created
            tabWorkspace?.attachDisplay(created, replacing: old)
            old?.closeWithoutQuestion()
            created.machineStateChanged(machine.runState)
            if MachineWindowModel.shouldSelectTabAfterTransition(to: machine.runState, reason: machine.stateChangeReason) {
                tabWorkspace?.activateMachineWindow(created.display.window)
            }
        } catch {
            FileHandle.standardError.write(Data("OpenDesktop: окно машины не открыто: \(error)\n".utf8))
        }
    }

    func windowClosed(_ controller: MachineWindowController) {
        if windows[controller.machine.id] === controller { windows[controller.machine.id] = nil }
        if active === controller { active = nil }
        tabWorkspace?.displayClosed()
        objectWillChange.send()
    }

    func windowBecameKey(_ controller: MachineWindowController) {
        if active !== controller { active = controller }
    }

    func windowResignedKey(_ controller: MachineWindowController) {
        if active === controller { active = nil }
    }

    /// A window changed what the menus show (capture, scaling).
    func changed() { objectWillChange.send() }

    func windowTitleChanged(_ controller: MachineWindowController) {
        tabWorkspace?.updateDisplayBadge(controller)
        changed()
    }

    /// S11-12: the displays changed; every machine window rebuilds itself.
    func screenParametersChanged() { windows.values.forEach { $0.screenParametersChanged() } }

    // MARK: menu state and actions (the active window)

    var scaling: WindowScaling? { active?.scaling }
    var canToggleCapture: Bool {
        guard let active else { return false }
        return active.isCaptured || InputCaptureModel.canCapture(
            run: active.runState, windowIsKey: true, input: active.display.inputPhase)
    }
    var captureMenuTitle: String { MachineWindowModel.captureMenuTitle(captured: active?.isCaptured ?? false) }

    func setScaling(_ scaling: WindowScaling) { active?.setScaling(scaling) }
    func toggleFullScreen() { active?.toggleFullScreen() }
    func toggleCapture() { active?.toggleCapture() }
    var canSendCtrlAltDelete: Bool { active?.canSendCtrlAltDelete ?? false }
    func sendCtrlAltDelete() { active?.sendCtrlAltDelete() }
}
