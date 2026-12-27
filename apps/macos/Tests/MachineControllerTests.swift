import Combine
import Darwin
import Foundation
import ODLocalization
@testable import ODShared
import XCTest
@testable import OpenDesktop

// Tests of the library state of S11-06b (Sources/App/MachineController.swift, LibraryModel.swift). No window and no process: the controller
// takes a fake session in place of `ControlClientV2` and the tests deliver the events themselves, as the client would on the main queue.
// Every machine here is test-only, without a guest. Run: `swift test --filter MachineController` from apps/.

private final class FakeSession: MachineSession {
    enum Call: Equatable { case configure, start, pause, resume, stop, query, close, terminate }
    var calls: [Call] = []
    /// The `reason` of every `PAUSE` and `RESUME` in order (S11-12).
    var reasons: [ControlV2Reason] = []
    var fileAttachCount = 0
    var fileAttachCompletion: ControlClientV2.Completion?
    var fileCancelCompletion: ControlClientV2.Completion?
    var closeCount = 0
    func requestAttachFile(_ fd: Int32, assigned: @escaping (UInt32) -> Void, completion: @escaping ControlClientV2.Completion) {
        Darwin.close(fd)
        fileAttachCount += 1
        assigned(UInt32(fileAttachCount))
        fileAttachCompletion = completion
    }
    func requestCancelFile(_ id: UInt32, completion: @escaping ControlClientV2.Completion) { fileCancelCompletion = completion }
    var configure: ControlV2Configure?
    var processID: pid_t?
    private var pending: [Call: ControlClientV2.Completion] = [:]

    func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion) {
        calls.append(.configure)
        self.configure = configure
        pending[.configure] = completion
    }
    func requestStart(completion: @escaping ControlClientV2.Completion) { calls.append(.start); pending[.start] = completion }
    func requestPause(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {
        calls.append(.pause); reasons.append(reason); pending[.pause] = completion
    }
    func requestResume(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {
        calls.append(.resume); reasons.append(reason); pending[.resume] = completion
    }
    func requestStop(completion: @escaping ControlClientV2.Completion) { calls.append(.stop); pending[.stop] = completion }
    func requestQuery(completion: @escaping ControlClientV2.Completion) { calls.append(.query); pending[.query] = completion }
    func closeStoppedSession() { calls.append(.close); closeCount += 1 }
    func terminateSession() { calls.append(.terminate) }

    func complete(_ call: Call, _ result: Result<ControlV2Reply, ControlClientError>) {
        guard let completion = pending.removeValue(forKey: call) else { return XCTFail("\(call) was not requested") }
        completion(result)
    }

    func ack(_ call: Call, kind: ControlV2Kind, state: ControlV2State) {
        complete(call, .success(.ack(ControlV2Ack(ackedKind: kind.rawValue, state: state.rawValue))))
    }
}

private final class FakeLauncher {
    var launches: [ControlClientLaunch] = []
    var sessions: [FakeSession] = []
    var handlers: [ControlClientV2.EventHandler] = []
    var failure: Error?
    /// The pid that the next fake session reports (S11-11); `nil` is "not known".
    var nextPID: pid_t?

    var launcher: MachineLauncher {
        { [self] launch, handler in
            if let failure { throw failure }
            launches.append(launch)
            handlers.append(handler)
            let session = FakeSession()
            session.processID = nextPID
            sessions.append(session)
            return session
        }
    }

    var session: FakeSession { sessions[sessions.count - 1] }
    func emit(_ event: ControlClientEvent, from index: Int? = nil) { handlers[index ?? handlers.count - 1](event) }
}

private func makeStatus(_ configure: (inout BundleConfig) -> Void = { _ in }) -> CatalogBundleStatus {
    var config = BundleConfig(name: "Тест")
    configure(&config)
    return .config(.valid(config))
}

private let vmhost = VMHostLocation(url: URL(fileURLWithPath: "/x/od-vmhost"), source: .argument, isExecutable: true)

private func makeController(
    _ launcher: FakeLauncher, status: CatalogBundleStatus = makeStatus(), executable: Bool = true
) -> MachineController {
    let location = executable ? vmhost : VMHostLocation(url: vmhost.url, source: .argument, isExecutable: false)
    let entry = CatalogEntry(bundleURL: URL(fileURLWithPath: "/x/Тест.odvm"))
    let machine = MachineController(
        entry: entry, status: status, vmhost: location, launcher: launcher.launcher, hostMemoryBytes: 64 << 30)
    // These state-transition tests use a fake bundle path; free space is tested by HostConditionsDiskSpaceXCTests.
    machine.availableSpace = { _ in nil }
    return machine
}

private func changed(_ from: ControlV2State, _ to: ControlV2State, request: UInt32 = 0) -> ControlClientEvent {
    .stateChanged(from: from, to: to, reason: ControlV2Reason.user.rawValue, requestID: request)
}

private func exitEvent(_ termination: ControlClientExit.Termination, rejection: StartRejection? = nil) -> ControlClientEvent {
    .exited(ControlClientExit(termination: termination, startRejection: rejection))
}

/// Brings a controller to `running` the way the events do: start, READY, CONFIGURE, START, `stateChanged`, ACK.
private func runToRunning(_ machine: MachineController, _ launcher: FakeLauncher) {
    machine.start()
    launcher.emit(.ready)
    launcher.session.ack(.configure, kind: .configure, state: .stopped)
    launcher.emit(changed(.stopped, .running, request: 2))
    launcher.session.ack(.start, kind: .start, state: .running)
}

private func localizedUI(_ key: String, _ fallback: String) -> String {
    AppLocalization.string(key, defaultValue: fallback)
}

private func localizedTitle(_ entry: ErrorEntry) -> String {
    AppLocalization.string(entry.titleKey, defaultValue: entry.title)
}

private func localizedFragment(_ entry: ErrorEntry) -> String {
    ErrorPresentation.lowercasedFirst(localizedTitle(entry))
}

private func expectedStartFailure(_ entry: ErrorEntry) -> String {
    AppLocalization.format("display.start-failed", defaultValue: "Could not start: %@.", arguments: [localizedFragment(entry)])
}

private func expectedProcessEnded(_ entry: ErrorEntry) -> String {
    AppLocalization.format("display.process-ended", defaultValue: "Machine process ended: %@", arguments: [localizedFragment(entry)])
}

private func expectedOperationFailure(_ operationKey: String, _ fallbackOperation: String, entry: ErrorEntry) -> String {
    AppLocalization.format("display.operation-refused", defaultValue: "%@: %@.", arguments: [
        localizedUI(operationKey, fallbackOperation), localizedFragment(entry),
    ])
}

private func localizedExitEntry(_ termination: ControlClientExit.Termination, rejection: StartRejection? = nil) -> ErrorEntry {
    ErrorCatalog.entry(for: ControlClientExit(termination: termination, startRejection: rejection))
}

private func localizedRequest(_ id: String) -> String {
    "\(localizedUI("details.request", "Request:")) \(id)"
}

private func localizedSignal(_ signal: String) -> String {
    AppLocalization.format("details.signal", defaultValue: "Signal: %@", arguments: [signal])
}

// MARK: 1. the table of actions (CONTROL_PROTOCOL_V2.md 7.2), a pure function

final class MachineActionTableXCTests: XCTestCase {
    private func allowed(_ state: MachineRunState, session: Bool = true, inFlight: Bool = false, usable: Bool = true) -> Set<MachineAction> {
        MachineActionTable.allowed(state: state, hasSession: session, requestInFlight: inFlight, bundleUsable: usable)
    }

    func testStoppedWithoutProcessMayStartAndBeDeleted() {
        XCTAssertEqual(allowed(.stopped, session: false), [.start, .delete])
    }

    func testStoppedWithoutSessionIsBlockedDuringOfflineOperation() {
        XCTAssertEqual(allowed(.stopped, session: false, inFlight: true), [])
        XCTAssertEqual(allowed(.stopped, session: false, inFlight: true, usable: false), [])
        XCTAssertEqual(allowed(.stopped, session: false, inFlight: false), [.start, .delete])
    }

    func testBrokenBundleCannotStartButCanBeRemoved() {
        XCTAssertEqual(allowed(.stopped, session: false, usable: false), [.delete])
    }

    func testRunningMayPauseAndStop() {
        XCTAssertEqual(allowed(.running), [.pause, .stop])
    }

    func testPausedMayResumeAndStop() {
        XCTAssertEqual(allowed(.paused), [.resume, .stop])
    }

    func testShuttingDownAcceptsOnlyStop() {
        // 7.2 note 4: STOP is the one explicit exception in `shutting_down`.
        XCTAssertEqual(allowed(.shuttingDown), [.stop])
    }

    func testStoppedWithProcessAndFailedOfferNothing() {
        XCTAssertEqual(allowed(.stopped, session: true), [], "the process is going away: a new start waits for `exited`")
        XCTAssertEqual(allowed(.failed), [], "`failed` is terminal for the process (7.2: closed)")
    }

    func testStartingOffersOnlyAbortEvenWithARequestInFlight() {
        XCTAssertEqual(allowed(.starting), [.abort], "the way out of a VMHost that never says READY")
        XCTAssertEqual(allowed(.starting, inFlight: true), [.abort], "CONFIGURE or START may be unanswered too")
        for state in [MachineRunState.running, .paused, .shuttingDown, .stopped, .failed] {
            XCTAssertFalse(allowed(state, inFlight: false).contains(.abort), "\(state)")
            XCTAssertFalse(allowed(state, session: false).contains(.abort), "\(state) without a session")
        }
    }

    func testNothingIsActiveWhileARequestIsInFlight() {
        for state in [MachineRunState.running, .paused, .shuttingDown, .stopped, .failed] {
            XCTAssertEqual(allowed(state, inFlight: true), [], "\(state)")
        }
    }

    func testDeleteOnlyInStoppedWithoutProcess() {
        for state in [MachineRunState.running, .paused, .shuttingDown, .starting, .failed] {
            XCTAssertFalse(allowed(state, session: true).contains(.delete), "\(state)")
            XCTAssertFalse(allowed(state, session: false).contains(.delete), "\(state) without a session")
        }
        XCTAssertFalse(allowed(.stopped, session: true).contains(.delete))
    }

    func testEveryAllowedOperationIsAnOkCellOfTheTable() {
        // The operations the table gives as `ok` (7.2): PAUSE only in running, RESUME only in paused, START only in stopped (no process
        // yet: the application configures and starts in one action), STOP in running, paused and shutting_down.
        for state in [MachineRunState.stopped, .starting, .running, .paused, .shuttingDown, .failed] {
            for session in [true, false] {
                let set = allowed(state, session: session)
                if set.contains(.abort) { XCTAssertTrue(state == .starting && session) }
                if set.contains(.pause) { XCTAssertEqual(state, .running) }
                if set.contains(.resume) { XCTAssertEqual(state, .paused) }
                if set.contains(.start) { XCTAssertTrue(state == .stopped && !session) }
                if set.contains(.stop) { XCTAssertTrue([.running, .paused, .shuttingDown].contains(state) && session) }
            }
        }
    }

    func testWireStatesMapToRowStates() {
        XCTAssertEqual(MachineRunState(.stopped), .stopped)
        XCTAssertEqual(MachineRunState(.running), .running)
        XCTAssertEqual(MachineRunState(.paused), .paused)
        XCTAssertEqual(MachineRunState(.shuttingDown), .shuttingDown)
        XCTAssertEqual(MachineRunState(.failed), .failed)
    }
}

// MARK: 2. transitions by events

final class MachineControllerXCTests: XCTestCase {
    func testSnapshotOperationBlocksActionsUntilCompletionWithoutSession() {
        let machine = makeController(FakeLauncher(), status: makeStatus { $0.machineProfile = .windowsX64 })
        let completed = expectation(description: "offline operation completes")
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
        machine.performSnapshot(.list) { _ in
            XCTAssertFalse(machine.requestInFlight)
            XCTAssertEqual(machine.allowedActions, [.start, .delete])
            completed.fulfill()
        }
        XCTAssertTrue(machine.requestInFlight)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.allowedActions, [])
        wait(for: [completed], timeout: 5)
    }

    func testFileQueueWaitsForTerminalAndCancelRefusalDoesNotOverwriteSaved() throws {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.availableSpace = { _ in nil }
        runToRunning(machine, launcher)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let first = dir.appendingPathComponent("first.txt")
        let second = dir.appendingPathComponent("second.txt")
        try Data("first".utf8).write(to: first)
        try Data("second".utf8).write(to: second)
        var latest = ""
        var messages: [String] = []
        machine.onFileTransferChange = { text, _ in latest = text; messages.append(text) }
        XCTAssertTrue(machine.acceptFiles([first, second]))
        XCTAssertEqual(launcher.session.fileAttachCount, 1)
        launcher.session.fileAttachCompletion?(.success(.ack(ControlV2Ack(ackedKind: ControlV2Kind.attachResource.rawValue, state: ControlV2State.running.rawValue))))
        machine.cancelFileTransfer()
        launcher.emit(.fileTransferStatus(ControlV2FileTransferStatus(attachID: 1, status: 16, name: "first (1).txt")))
        XCTAssertEqual(latest, AppLocalization.format("display.file-saved", defaultValue: "Saved: %@", arguments: ["first (1).txt"]))
        XCTAssertEqual(launcher.session.fileAttachCount, 1)
        launcher.session.fileCancelCompletion?(.failure(.connectionClosed))
        XCTAssertEqual(launcher.session.fileAttachCount, 2)
        XCTAssertFalse(messages.contains { $0.contains(localizedUI("display.file-cancel-failed", "Could not cancel transfer.")) })
    }

    func testWindowsNATLaunchCarriesDerivedMAC() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, status: makeStatus { config in
            config.machineProfile = .windowsX64
            config.network = .nat
            config.identity = "12345678-1234-1234-1234-123456789abc"
            config.disks = [BundleDisk(location: .inBundle(name: BundleConfigLimits.windowsDiskName))]
        })
        machine.start()
        XCTAssertEqual(launcher.launches.first?.natMAC, "02ae1908d5ee")
    }

    func testStartShowsRunningOnlyAfterTheStateChangedEvent() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertTrue(machine.allows(.start))

        machine.start()
        XCTAssertEqual(launcher.launches.count, 1)
        XCTAssertEqual(launcher.launches[0].vmhostPath, "/x/od-vmhost")
        XCTAssertEqual(launcher.launches[0].bundlePath, "/x/Тест.odvm")
        XCTAssertFalse(launcher.launches[0].displayChannel, "no window host: no frame socket (S11-10 asks for it only with a host)")
        XCTAssertFalse(launcher.launches[0].inputChannel)
        XCTAssertEqual(machine.runState, .starting, "a live process is not `running`")
        XCTAssertTrue(machine.hasSession)
        XCTAssertEqual(machine.allowedActions, [.abort])
        XCTAssertEqual(launcher.session.calls, [], "nothing is sent before READY")

        launcher.emit(.ready)
        XCTAssertEqual(launcher.session.calls, [.configure])
        XCTAssertEqual(launcher.session.configure?.machineProfile, 1)
        XCTAssertEqual(launcher.session.configure?.memoryMiB, 4096)
        XCTAssertEqual(machine.runState, .starting, "READY and a sent CONFIGURE do not make a machine run")

        launcher.session.ack(.configure, kind: .configure, state: .stopped)
        XCTAssertEqual(launcher.session.calls, [.configure, .start])
        XCTAssertEqual(machine.runState, .starting, "an ACK is not a state: only `stateChanged` is")

        // 6.4: the state event comes before the terminal answer of the request that caused it.
        launcher.emit(changed(.stopped, .running, request: 2))
        XCTAssertEqual(machine.runState, .running)
        XCTAssertEqual(machine.allowedActions, [], "START is still in flight")
        launcher.session.ack(.start, kind: .start, state: .running)
        XCTAssertEqual(machine.allowedActions, [.pause, .stop])
    }

    func testAbortEndsAProcessThatNeverSaysReady() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.abort()
        XCTAssertEqual(launcher.launches.count, 0, "nothing to abort without a process")
        machine.start()
        XCTAssertEqual(machine.runState, .starting)
        machine.abort()
        XCTAssertEqual(launcher.session.calls, [.terminate], "SIGTERM, then SIGKILL, are the client's `terminate`")
        XCTAssertEqual(machine.runState, .starting, "the row changes at `exited`, not at the request to end")
        launcher.emit(exitEvent(.signaled(SIGTERM)))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testAbortWorksWhileConfigureIsUnanswered() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start()
        launcher.emit(.ready)
        XCTAssertTrue(machine.requestInFlight)
        XCTAssertEqual(machine.allowedActions, [.abort])
        machine.abort()
        XCTAssertEqual(launcher.session.calls, [.configure, .terminate])
        launcher.emit(exitEvent(.signaled(SIGKILL)))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.requestInFlight)
    }

    func testPauseAndResumeFollowTheEventsNotTheRequests() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)

        machine.pause()
        XCTAssertEqual(launcher.session.calls.last, .pause)
        XCTAssertEqual(machine.runState, .running, "a sent PAUSE changes nothing")
        XCTAssertEqual(machine.allowedActions, [])
        launcher.emit(changed(.running, .paused, request: 3))
        XCTAssertEqual(machine.runState, .paused)
        launcher.session.ack(.pause, kind: .pause, state: .paused)
        XCTAssertEqual(machine.allowedActions, [.resume, .stop])

        machine.resume()
        XCTAssertEqual(launcher.session.calls.last, .resume)
        XCTAssertEqual(machine.runState, .paused)
        launcher.emit(changed(.paused, .running, request: 4))
        launcher.session.ack(.resume, kind: .resume, state: .running)
        XCTAssertEqual(machine.runState, .running)
        XCTAssertEqual(machine.allowedActions, [.pause, .stop])
    }

    func testRefusedPauseKeepsTheStateAndSaysWhy() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        machine.pause()
        let report = ControlV2ErrorReport(code: ControlV2ErrorCode.pauseTimeout.rawValue, failedKind: ControlV2Kind.pause.rawValue, state: ControlV2State.running.rawValue)
        launcher.emit(.error(report, requestID: 3)) // the same ERROR reaches the event stream: the completion handles it
        launcher.session.complete(.pause, .failure(.refused(report, requestID: 3)))
        XCTAssertEqual(machine.runState, .running, "7.2: `pause_timeout` leaves `running`")
        XCTAssertEqual(machine.allowedActions, [.pause, .stop])
        let pauseTimeout = ErrorCatalog.entry(for: ControlV2ErrorCode.pauseTimeout)
        let pauseText = expectedOperationFailure("display.operation-pause", "Pause", entry: pauseTimeout)
        XCTAssertEqual(machine.notice?.text, pauseText)
        XCTAssertEqual(machine.notice?.details?.contains("pause_timeout (10)"), true)
        XCTAssertEqual(machine.notice?.details?.contains(localizedRequest("3")), true)
        XCTAssertFalse(machine.notice?.text.contains("3") ?? true, "request ID belongs in details only")
        machine.pause()
        launcher.session.complete(.pause, .failure(.refused(report, requestID: 9)))
        XCTAssertEqual(machine.notice?.details?.contains(localizedRequest("9")), true)
        XCTAssertFalse(machine.notice?.details?.contains(localizedRequest("3")) ?? true)
        machine.pause()
        launcher.session.complete(.pause, .failure(.refused(report, requestID: 0)))
        let unknownRequest = localizedRequest(localizedUI("details.request_unknown", "unknown"))
        XCTAssertTrue(machine.notice?.details?.contains(unknownRequest) ?? false)
        launcher.emit(.error(report, requestID: 0))
        XCTAssertTrue(machine.notice?.details?.contains(unknownRequest) ?? false)
    }

    func testUnexpectedExitMakesItsReasonTheHeadlineNotTheEarlierRefusal() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        machine.pause()
        let report = ControlV2ErrorReport(code: ControlV2ErrorCode.pauseTimeout.rawValue, failedKind: ControlV2Kind.pause.rawValue, state: ControlV2State.running.rawValue)
        launcher.session.complete(.pause, .failure(.refused(report)))
        let pauseText = expectedOperationFailure("display.operation-pause", "Pause", entry: ErrorCatalog.entry(for: ControlV2ErrorCode.pauseTimeout))
        XCTAssertEqual(machine.notice?.text, pauseText)
        launcher.emit(exitEvent(.signaled(SIGKILL))) // nobody asked for a STOP
        XCTAssertEqual(machine.notice?.text, localizedTitle(localizedExitEntry(.signaled(SIGKILL))))
        XCTAssertTrue(machine.notice?.details?.contains(pauseText) ?? false, "the earlier line is kept in the details")
        XCTAssertEqual(machine.notice?.details?.contains("pause_timeout (10)"), true)
    }

    func testStopEndsWithStoppedEventThenExit() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)

        machine.stop()
        XCTAssertEqual(launcher.session.calls.last, .stop)
        XCTAssertEqual(machine.runState, .running, "a sent STOP changes nothing")
        // 6.4: `STATE_CHANGED -> stopped`, `ACK`, then the connection is closed.
        launcher.emit(changed(.running, .stopped, request: 3))
        launcher.session.ack(.stop, kind: .stop, state: .stopped)
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertTrue(machine.hasSession, "the process has not been reaped yet")
        XCTAssertEqual(machine.allowedActions, [], "no new start and no delete before `exited`")

        launcher.emit(exitEvent(.exited(0)))
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertNil(machine.notice, "status 0 after a STOP is the normal end")
        XCTAssertEqual(machine.lastExit?.disposition, .stopped)
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testNaturalWindowsShutdownClosesIdleStoppedSessionAndWaitsForExit() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, status: makeStatus { $0.machineProfile = .windowsX64 })
        runToRunning(machine, launcher)

        launcher.emit(.stateChanged(from: .running, to: .stopped, reason: ControlV2Reason.guestShutdown.rawValue, requestID: 0))
        XCTAssertEqual(launcher.session.closeCount, 1)
        XCTAssertTrue(machine.hasSession, "the controller waits for the process exit event")
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertEqual(machine.allowedActions, [], "the machine remains busy until the VMHost exits")

        launcher.emit(exitEvent(.exited(0)))
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.lastExit?.disposition, .stopped)
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testNaturalWindowsShutdownDefersEOFUntilParallelQueryCompletes() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, status: makeStatus { $0.machineProfile = .windowsX64 })
        runToRunning(machine, launcher)
        machine.refresh()
        XCTAssertTrue(machine.requestInFlight == false, "QUERY does not occupy the action request slot")

        launcher.emit(.stateChanged(from: .running, to: .stopped, reason: ControlV2Reason.hostFailure.rawValue, requestID: 0))
        XCTAssertEqual(launcher.session.closeCount, 0)
        launcher.session.ack(.query, kind: .query, state: .stopped)
        XCTAssertEqual(launcher.session.closeCount, 1)
    }

    func testNaturalWindowsShutdownDefersEOFUntilFileCancelCompletes() throws {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, status: makeStatus { $0.machineProfile = .windowsX64 })
        runToRunning(machine, launcher)
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("cancel-\(UUID().uuidString).txt")
        try Data("fixture".utf8).write(to: file)
        defer { try? FileManager.default.removeItem(at: file) }
        XCTAssertTrue(machine.acceptFiles([file]))
        launcher.session.fileAttachCompletion?(.success(.ack(ControlV2Ack(ackedKind: ControlV2Kind.attachResource.rawValue, state: ControlV2State.running.rawValue))))
        machine.cancelFileTransfer()

        launcher.emit(.stateChanged(from: .running, to: .stopped, reason: ControlV2Reason.guestShutdown.rawValue, requestID: 0))
        XCTAssertEqual(launcher.session.closeCount, 0)
        launcher.session.fileCancelCompletion?(.failure(.connectionClosed))
        XCTAssertEqual(launcher.session.closeCount, 1)
    }

    func testNaturalShutdownDoesNotCloseAfterExplicitStopTransition() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, status: makeStatus { $0.machineProfile = .windowsX64 })
        runToRunning(machine, launcher)
        machine.stop()
        launcher.emit(.stateChanged(from: .running, to: .stopped, reason: ControlV2Reason.guestShutdown.rawValue, requestID: 3))
        XCTAssertEqual(launcher.session.closeCount, 0)
        launcher.session.ack(.stop, kind: .stop, state: .stopped)
        XCTAssertEqual(launcher.session.closeCount, 0, "the VMHost owns closure after STOP/ACK")
    }

    func testStartAgainAfterAnExit() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.exited(0)))
        machine.start()
        XCTAssertEqual(launcher.launches.count, 2)
        XCTAssertEqual(machine.runState, .starting)
    }

    func testBusyFromVMHostIsShownAsAnotherProcessHoldsTheMachine() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start()
        launcher.emit(.startRejected(.busy))
        XCTAssertEqual(machine.runState, .starting, "the row changes at `exited`")
        XCTAssertEqual(machine.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ControlV2ErrorCode.busy)))

        launcher.emit(exitEvent(.exited(3), rejection: .busy))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.lastExit?.isBusy, true)
        XCTAssertEqual(machine.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ControlV2ErrorCode.busy)))
        XCTAssertNotEqual(machine.runState, .running, "never `running` for a process that exists")
        XCTAssertEqual(machine.allowedActions, [.start, .delete], "the user may repeat the start: there are no automatic retries")
        XCTAssertEqual(launcher.launches.count, 1)
    }

    func testExitBySignalIsAStoppedMachineWithTheSignal() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.signaled(SIGKILL)))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.lastExit?.disposition, .killedBySignal)
        XCTAssertEqual(machine.notice?.text, localizedTitle(localizedExitEntry(.signaled(SIGKILL))))
        XCTAssertEqual(machine.notice?.details?.contains(localizedSignal("9")), true)
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testExitStatusesOfSection123() {
        for code: Int32 in [2, 4, 5, 6, 77] {
            let launcher = FakeLauncher()
            let machine = makeController(launcher)
            runToRunning(machine, launcher)
            launcher.emit(exitEvent(.exited(code)))
            XCTAssertEqual(machine.runState, .stopped, "status \(code)")
            let termination = ControlClientExit.Termination.exited(code)
            XCTAssertEqual(machine.notice?.text, localizedTitle(localizedExitEntry(termination)), "status \(code)")
            let statusDetails = AppLocalization.format("details.process_status", defaultValue: "Process status: %@", arguments: [String(code)])
            XCTAssertTrue(machine.notice?.details?.contains(statusDetails) ?? false, "status \(code) is in the details")
        }
    }

    func testFailedStateIsTerminalAndTheExitMakesItStopped() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(changed(.running, .failed))
        XCTAssertEqual(machine.runState, .failed)
        XCTAssertEqual(machine.allowedActions, [])
        XCTAssertNotNil(machine.notice)
        launcher.emit(exitEvent(.exited(6)))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertEqual(machine.lastExit?.disposition, .hostFailed)
        XCTAssertEqual(machine.notice?.text, localizedTitle(ErrorCatalog.entry(for: ControlV2ErrorCode.hostFailure)), "the cause is kept next to the status")
        XCTAssertEqual(machine.notice?.details?.contains(localizedUI("display.failed-state-detail", "State: failed (from STATE_CHANGED event)")), true, "no ERROR was sent: the state came from the event")
        let statusDetails = AppLocalization.format("details.process_status", defaultValue: "Process status: %@", arguments: ["6"])
        XCTAssertTrue(machine.notice?.details?.contains(statusDetails) ?? false)
    }

    func testProtocolViolationKeepsItsTextNextToTheSignal() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(.protocolViolation("bad frame"))
        launcher.emit(exitEvent(.signaled(SIGTERM)))
        XCTAssertEqual(machine.notice?.text, localizedTitle(ErrorCatalog.entry(for: ClientIssue.protocolViolation)))
        XCTAssertEqual(machine.notice?.details?.contains("bad frame"), true)
        XCTAssertEqual(machine.notice?.details?.contains(localizedSignal("15")), true)
    }

    func testLaunchRefusalForDisksDoesNotSpawnAVMHost() {
        let launcher = FakeLauncher()
        let status = makeStatus { $0.disks = [BundleDisk(location: .inBundle(name: "root.raw"))] }
        let machine = makeController(launcher, status: status)
        XCTAssertTrue(machine.allows(.start), "the button is active (the table); the refusal is the answer")
        machine.start()
        XCTAssertEqual(launcher.launches.count, 0)
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.notice?.details?.contains("unsupported_durability"), true)
    }

    func testMemoryAboveHalfOfTheHostIsRefusedLocally() {
        let launcher = FakeLauncher()
        let status = makeStatus { $0.memoryMiB = 40_000 }
        let machine = makeController(launcher, status: status) // the host has 64 GiB: the limit is 32768 MiB
        machine.start()
        XCTAssertEqual(launcher.launches.count, 0)
        XCTAssertEqual(machine.notice?.details?.contains("host_memory_exceeded (12)"), true)
        let memoryDetails = AppLocalization.format(
            "details.memory_limit", defaultValue: "Requested: %d MiB, limit: %d MiB", arguments: [40_000, 32_768])
        XCTAssertTrue(machine.notice?.details?.contains(memoryDetails) ?? false, "the requested size and limit are in the details")
        XCTAssertFalse(machine.notice?.text.contains("40000") ?? true, "the requested size is not in the headline")
    }

    func testSpawnFailureLeavesAStoppedMachine() {
        let launcher = FakeLauncher()
        launcher.failure = POSIXError(.ENOENT)
        let machine = makeController(launcher)
        machine.start()
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ClientIssue.spawnFailed)))
    }

    func testMissingVMHostIsReportedWithoutSpawning() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher, executable: false)
        machine.start()
        XCTAssertEqual(launcher.launches.count, 0)
        XCTAssertEqual(machine.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ClientIssue.vmhostMissing)))
    }

    func testIncompatibleOrDamagedBundleCannotStart() {
        let launcher = FakeLauncher()
        let issue = BundleConfigIssue(field: "schema_version", rule: "newer")
        let machine = makeController(launcher, status: .config(.incompatible(issue)))
        XCTAssertEqual(machine.allowedActions, [.delete])
        machine.start()
        XCTAssertEqual(launcher.launches.count, 0)
        XCTAssertEqual(MachinePresentation.bundleText(.config(.incompatible(issue))), localizedUI("display.bundle-incompatible", "Incompatible"))
        XCTAssertEqual(MachinePresentation.bundleText(.config(.invalid(issue))), localizedUI("display.bundle-invalid", "Corrupted"))
    }

    func testRefusedConfigureClosesTheSessionWithStop() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start()
        launcher.emit(.ready)
        let report = ControlV2ErrorReport(code: ControlV2ErrorCode.invalidConfig.rawValue, failedKind: ControlV2Kind.configure.rawValue, state: ControlV2State.stopped.rawValue)
        launcher.session.complete(.configure, .failure(.refused(report, requestID: 12)))
        XCTAssertEqual(launcher.session.calls, [.configure, .stop], "STOP is valid in `stopped` and ends the process")
        XCTAssertEqual(machine.runState, .starting)
        XCTAssertEqual(machine.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ControlV2ErrorCode.invalidConfig)))
        XCTAssertTrue(machine.notice?.details?.contains(localizedRequest("12")) ?? false)
        launcher.session.ack(.stop, kind: .stop, state: .stopped)
        launcher.emit(exitEvent(.exited(0)))
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertNotNil(machine.notice, "a normal end does not erase the reason")
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testRefusedRefreshIncludesItsRequestID() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        machine.refresh()
        let report = ControlV2ErrorReport(code: .invalidArgument, failedKind: ControlV2Kind.query.rawValue,
                                          state: ControlV2State.running.rawValue)
        launcher.session.complete(.query, .failure(.refused(report, requestID: 41)))
        XCTAssertTrue(machine.notice?.details?.contains(localizedRequest("41")) ?? false)
    }

    func testRefusedStartClosesTheSessionToo() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start()
        launcher.emit(.ready)
        launcher.session.ack(.configure, kind: .configure, state: .stopped)
        let report = ControlV2ErrorReport(code: ControlV2ErrorCode.hostMemoryExceeded.rawValue, failedKind: ControlV2Kind.start.rawValue, state: ControlV2State.stopped.rawValue)
        launcher.session.complete(.start, .failure(.refused(report)))
        XCTAssertEqual(launcher.session.calls, [.configure, .start, .stop])
        XCTAssertEqual(machine.runState, .starting, "no `stateChanged`: the row does not claim `stopped` or `running`")
    }

    func testEventsOfAnEarlierSessionAreIgnored() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.exited(0)))
        machine.start()
        launcher.emit(changed(.stopped, .running), from: 0)
        XCTAssertEqual(machine.runState, .starting)
        launcher.emit(exitEvent(.signaled(SIGKILL)), from: 0)
        XCTAssertTrue(machine.hasSession, "the old process's exit is not the new process's")
        XCTAssertEqual(machine.runState, .starting)
    }

    func testRefreshAsksOnceAndDoesNotChangeTheState() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.refresh()
        XCTAssertEqual(launcher.launches.count, 0, "no session: nothing to ask, nothing is spawned")
        runToRunning(machine, launcher)
        machine.refresh()
        XCTAssertEqual(launcher.session.calls.filter { $0 == .query }.count, 1)
        XCTAssertEqual(machine.allowedActions, [.pause, .stop], "QUERY may be sent while no other request is in flight and blocks nothing")
        launcher.session.complete(
            .query, .success(.state(ControlV2StateReport(state: ControlV2State.paused.rawValue, flags: 1, lastReason: 1))))
        XCTAssertEqual(machine.runState, .running, "only events change the row")
        XCTAssertEqual(machine.lastQueryText?.contains("paused"), true)
    }

    func testNoTimerAsksTheVMHost() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        let expectation = expectation(description: "wait")
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { expectation.fulfill() }
        wait(for: [expectation], timeout: 3)
        XCTAssertEqual(launcher.session.calls, [.configure, .start], "nothing was sent by itself")
    }

    func testPresentationTexts() {
        XCTAssertEqual(MachinePresentation.memoryText(mib: 4096), AppLocalization.format("display.memory-gib", defaultValue: "%ld GiB", arguments: [4]))
        XCTAssertEqual(MachinePresentation.memoryText(mib: 512), AppLocalization.format("display.memory-mib", defaultValue: "%ld MiB", arguments: [512]))
        XCTAssertEqual(MachinePresentation.memoryText(mib: 1536), AppLocalization.format("display.memory-mib", defaultValue: "%ld MiB", arguments: [1536]))
        XCTAssertEqual(MachinePresentation.stateText(.running), localizedUI("display.state-running", "Running"))
        XCTAssertEqual(MachinePresentation.stateText(.starting), localizedUI("display.state-starting", "Starting…"))
        XCTAssertEqual(MachinePresentation.profileText(.displayTestPattern), localizedUI("display.profile-test-pattern", "Test Pattern (test only, no guest)"))
        XCTAssertEqual(MachinePresentation.profileText(.displayTwoScreensTest), localizedUI("display.profile-two-screens", "Two Displays Test (test only, no guest)"))
        let entry = CatalogEntry(bundleURL: URL(fileURLWithPath: "/x/Моя.odvm"))
        XCTAssertEqual(MachinePresentation.displayName(entry: entry, status: .directoryMissing), "Моя")
        XCTAssertEqual(MachinePresentation.displayName(entry: entry, status: makeStatus()), "Тест")
    }
}

// MARK: 3. the library model: opening and deleting

final class LibraryModelXCTests: XCTestCase {
    private var root: URL!
    private var indexURL: URL { root.appendingPathComponent("support/Library.plist") }
    private var defaultDirectory: URL { root.appendingPathComponent("Documents", isDirectory: true) }

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("od-library-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: defaultDirectory, withIntermediateDirectories: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        super.tearDown()
    }

    private func makeModel(_ launcher: FakeLauncher = FakeLauncher()) -> LibraryModel {
        LibraryModel(
            catalog: Catalog(indexURL: indexURL, defaultDirectory: defaultDirectory), vmhost: vmhost, launcher: launcher.launcher,
            hostMemoryBytes: 64 << 30)
    }

    @discardableResult
    private func makeBundle(_ name: String, configure: (inout BundleConfig) -> Void = { _ in }) throws -> URL {
        let bundle = defaultDirectory.appendingPathComponent("\(name).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        var config = BundleConfig(name: name)
        configure(&config)
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        return bundle
    }

    func testNetworkSettingIsStoredOnlyForStoppedWindows() throws {
        let bundle = try makeBundle("Windows") { config in
            config.machineProfile = .windowsX64
            config.vcpuCount = 2
            config.disks = [BundleDisk(location: .inBundle(name: BundleConfigLimits.windowsDiskName))]
        }
        let model = makeModel()
        model.load()
        XCTAssertTrue(model.open(bundle: bundle))
        let machine = try XCTUnwrap(model.selected)
        XCTAssertEqual(machine.config?.network, .some(.none))
        try model.updateNetwork(for: machine, to: .nat)
        XCTAssertEqual(BundleConfigCodec.read(bundle: bundle).config?.network, .nat)
        try model.updateNetwork(for: machine, to: .none)
        XCTAssertEqual(BundleConfigCodec.read(bundle: bundle).config?.network, .some(.none))
        let testBundle = try makeBundle("Pattern")
        XCTAssertTrue(model.open(bundle: testBundle))
        XCTAssertThrowsError(try model.updateNetwork(for: try XCTUnwrap(model.selected), to: .nat))
    }

    func testEmptyLibraryHasNoMachines() {
        let model = makeModel()
        model.load()
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertNil(model.selected)
    }

    func testOpenListsAndSelectsTheBundle() throws {
        let other = try makeBundle("Other")
        let bundle = try makeBundle("Open")
        let model = makeModel()
        model.load()
        XCTAssertEqual(model.machines.count, 2, "the default directory is scanned when there is no index")
        XCTAssertTrue(model.open(bundle: bundle))
        XCTAssertEqual(model.selected?.entry.bundleURL.standardizedFileURL, bundle.standardizedFileURL)
        XCTAssertEqual(model.machines.count, 2, "the same bundle is not listed twice")
        XCTAssertTrue(model.open(bundle: other))
        XCTAssertEqual(model.selected?.displayName, "Other")
    }

    func testOpenOfANonDirectoryIsReportedNotListed() throws {
        let file = root.appendingPathComponent("file")
        try Data().write(to: file)
        let model = makeModel()
        model.load()
        XCTAssertFalse(model.open(bundle: file))
        XCTAssertNotNil(model.banner)
        XCTAssertTrue(model.machines.isEmpty)
    }

    func testDeleteWithoutFilesKeepsTheBundleOnDisk() throws {
        let bundle = try makeBundle("Keep")
        let model = makeModel()
        model.load()
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertTrue(machine.allows(.delete))
        try model.delete(machine, deleteFiles: false)
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("config.plist").path), "the directory stays")
        // The index no longer lists it: a new model loads the index and does not bring the machine back.
        let again = makeModel()
        again.load()
        XCTAssertTrue(again.machines.isEmpty)
    }

    func testDeleteWithFilesRemovesTheDirectory() throws {
        let bundle = try makeBundle("Gone")
        let model = makeModel()
        model.load()
        try model.delete(try XCTUnwrap(model.machines.first), deleteFiles: true)
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testDeleteWithFilesRemovesPersistedBookmarkEntryBeforeItBecomesUnresolvable() throws {
        let bundle = try makeBundle("GoneWithBookmark")
        let model = makeModel()
        model.load()
        XCTAssertTrue(try model.catalog.save(), "persist the bookmark before deleting its bundle")
        let machine = try XCTUnwrap(model.machines.first)

        try model.delete(machine, deleteFiles: true)

        XCTAssertTrue(model.machines.isEmpty, "a removed bundle must not remain as a missing-catalog row")
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
        let persisted = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil) as! [String: Any]
        XCTAssertEqual((persisted["machines"] as? [Any])?.count, 0)
        let reopened = makeModel()
        reopened.load()
        XCTAssertTrue(reopened.machines.isEmpty)
    }

    func testDeleteWithFilesFailureForOpenedEntryDoesNotPretendTheFilesWereDeleted() throws {
        let bundle = try makeDirectory("OpenedWithStaleIndex.odvm", config: true, in: root.appendingPathComponent("Elsewhere", isDirectory: true))
        let model = makeModel()
        model.load()
        XCTAssertTrue(model.open(bundle: bundle))
        let machine = try XCTUnwrap(model.machines.first)
        let savedIndex = try Data(contentsOf: indexURL)

        // Simulate another writer removing this entry, then refresh retaining the explicitly opened row.
        let otherWriter = Catalog(indexURL: indexURL, defaultDirectory: defaultDirectory)
        otherWriter.load()
        try otherWriter.remove(machine.entry)
        model.refresh()
        XCTAssertTrue(model.catalog.entries.isEmpty)
        XCTAssertEqual(model.machines.map(\.id), [machine.id])

        // The bookmark becomes valid again before deletion, while the model's current Catalog still has no listed entry.
        try savedIndex.write(to: indexURL)
        try FileManager.default.removeItem(at: bundle.appendingPathComponent(BundleConfigLimits.fileName))

        XCTAssertThrowsError(try model.delete(machine, deleteFiles: true)) {
            XCTAssertEqual($0 as? BundleRemovalError, .notABundle)
        }
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
        XCTAssertTrue(model.machines.contains(where: { $0.id == machine.id }))
        XCTAssertFalse(model.banner?.contains(localizedUI("library.files_deleted", "Machine files removed")) == true)
    }

    func testDeleteIsRefusedWhileAProcessExists() throws {
        let bundle = try makeBundle("Busy")
        let launcher = FakeLauncher()
        let model = makeModel(launcher)
        model.load()
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertTrue(machine.allows(.start), "status: \(machine.bundleStatus)")
        // The disk-space gate is covered separately. A host may report zero bytes available for important usage,
        // in which case start correctly refuses to launch and this test would never create a live session.
        machine.availableSpace = { _ in nil }
        machine.start()
        XCTAssertEqual(launcher.launches.count, 1, "notice: \(String(describing: machine.notice))")
        XCTAssertTrue(machine.hasSession)
        XCTAssertThrowsError(try model.delete(machine, deleteFiles: true)) { XCTAssertEqual($0 as? BundleRemovalError, .notStopped) }
        XCTAssertEqual(model.machines.count, 1)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testFilesOfAMachineWithDisksAreNotDeletedBeforeS906() throws {
        let bundle = try makeBundle("Disks") { $0.disks = [BundleDisk(location: .inBundle(name: "root.raw"))] }
        let model = makeModel()
        model.load()
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertFalse(LibraryModel.canDeleteFiles(of: machine))
        XCTAssertThrowsError(try model.delete(machine, deleteFiles: true)) {
            XCTAssertEqual($0 as? BundleRemovalError, .unsupportedDurability)
        }
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
        XCTAssertEqual(model.machines.count, 1, "nothing changed")
        try model.delete(machine, deleteFiles: false) // the library entry alone may go
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testRemoveFilesRefusesALinkAFileAndAForeignDirectory() throws {
        let target = try makeBundle("Target")
        let link = root.appendingPathComponent("Link.odvm")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: target)
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: link)) { XCTAssertEqual($0 as? BundleRemovalError, .notADirectory) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: target.path))

        let foreign = root.appendingPathComponent("Documents-of-the-user", isDirectory: true)
        try FileManager.default.createDirectory(at: foreign, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: foreign.appendingPathComponent("photo.jpg"))
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: foreign)) { XCTAssertEqual($0 as? BundleRemovalError, .notABundle) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: foreign.appendingPathComponent("photo.jpg").path))
    }

    func testRemoveFilesRefusesABundleWhoseLockIsHeld() throws {
        let bundle = try makeBundle("Locked")
        let held = try BundleWriterLock.acquire(bundle: bundle)
        defer { held.release() }
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: bundle)) { XCTAssertEqual($0 as? BundleRemovalError, .inUse) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    /// A directory with the given name under the test root; `config` puts a valid `config.plist` into it, and `photo.jpg` stands for a user's file.
    private func makeDirectory(_ name: String, config: Bool, in parent: URL? = nil) throws -> URL {
        let directory = (parent ?? root).appendingPathComponent(name, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: directory.appendingPathComponent("photo.jpg"))
        if config { try BundleConfigStore.write(BundleConfig(name: "Чужой"), bundle: directory, mode: .create) }
        return directory
    }

    /// A model whose index cannot be written: the directory of the index is a regular file.
    private func makeModelWithUnwritableIndex() throws -> LibraryModel {
        let blocker = root.appendingPathComponent("blocker")
        try Data("not a directory".utf8).write(to: blocker)
        return LibraryModel(
            catalog: Catalog(indexURL: blocker.appendingPathComponent("Library.plist"), defaultDirectory: defaultDirectory), vmhost: vmhost,
            launcher: FakeLauncher().launcher, hostMemoryBytes: 64 << 30)
    }

    func testDirectoryWithConfigButWithoutSuffixIsNeitherDeletedNorListed() throws {
        let foreign = try makeDirectory("Photos", config: true)
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: foreign)) { XCTAssertEqual($0 as? BundleRemovalError, .notABundle) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: foreign.appendingPathComponent("photo.jpg").path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: foreign.appendingPathComponent("config.plist").path))

        let model = makeModel()
        model.load()
        XCTAssertFalse(model.open(bundle: foreign))
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertNil(model.selected)
        let notABundle = localizedFragment(ErrorCatalog.entry(for: LibraryIssue.notABundle))
        let expectedBanner = AppLocalization.format(
            "library.open.error", defaultValue: "Could not open “%@”: %@.", arguments: ["Photos", notABundle])
        XCTAssertEqual(model.banner, expectedBanner)
        XCTAssertFalse(model.banner?.contains(root.path) == true, "the path is in the details, not in the headline")
        XCTAssertTrue(model.bannerDetails?.contains(foreign.path) == true)
        XCTAssertFalse(FileManager.default.fileExists(atPath: indexURL.path), "a refused directory writes nothing to the index")
        XCTAssertTrue(model.catalog.entries.isEmpty)
    }

    func testBundleWithoutConfigOrWithLinkedConfigIsNotDeletedNorOpened() throws {
        let empty = try makeDirectory("Empty.odvm", config: false)
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: empty)) { XCTAssertEqual($0 as? BundleRemovalError, .notABundle) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: empty.appendingPathComponent("photo.jpg").path))

        let linked = try makeDirectory("Linked.odvm", config: false)
        let real = root.appendingPathComponent("real-config.plist")
        try Data("x".utf8).write(to: real)
        try FileManager.default.createSymbolicLink(at: linked.appendingPathComponent("config.plist"), withDestinationURL: real)
        XCTAssertThrowsError(try LibraryModel.removeBundleFiles(at: linked)) { XCTAssertEqual($0 as? BundleRemovalError, .notABundle) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: linked.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: real.path))

        let model = makeModel()
        model.load()
        XCTAssertFalse(model.open(bundle: empty))
        XCTAssertFalse(model.open(bundle: linked))
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: indexURL.path))
    }

    func testDeleteOfAListedBundleWithoutConfigKeepsTheFiles() throws {
        let bundle = try makeDirectory("NoConfig.odvm", config: false, in: defaultDirectory) // the scan of the default directory lists it
        let model = makeModel()
        model.load()
        XCTAssertTrue(try model.catalog.save(), "persist the bookmark before the refused file deletion")
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertThrowsError(try model.delete(machine, deleteFiles: true)) { XCTAssertEqual($0 as? BundleRemovalError, .notABundle) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("photo.jpg").path))
        XCTAssertEqual(model.machines.count, 1, "nothing changed")
        let persisted = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil) as! [String: Any]
        XCTAssertEqual((persisted["machines"] as? [Any])?.count, 1, "failed file deletion must leave the catalog record intact")
        try model.delete(machine, deleteFiles: false)
        XCTAssertTrue(model.machines.isEmpty)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testRefreshKeepsABundleOpenedThisRunWhenTheIndexCannotBeWritten() throws {
        let away = try makeDirectory("Away.odvm", config: true, in: root.appendingPathComponent("Elsewhere", isDirectory: true))
        let model = try makeModelWithUnwritableIndex()
        model.load()
        XCTAssertTrue(model.open(bundle: away), "the machine is shown although the list is not saved")
        XCTAssertEqual(model.machines.count, 1)
        XCTAssertEqual(model.banner, ErrorPresentation.library(.indexNotSaved).fullText)
        model.refresh()
        XCTAssertEqual(model.machines.count, 1, "`refresh` re-reads the index and must not lose a machine opened in this run")
        XCTAssertEqual(model.machines.first?.entry.bundleURL.standardizedFileURL, away.standardizedFileURL)
        model.refresh()
        XCTAssertEqual(model.machines.count, 1, "and does not list it twice")
    }

    func testRefreshKeepsABundleOpenedThisRunWhenTheIndexIsNewer() throws {
        try FileManager.default.createDirectory(at: indexURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        let newer = try PropertyListSerialization.data(fromPropertyList: ["schema_version": 2, "machines": []], format: .xml, options: 0)
        try newer.write(to: indexURL)
        let away = try makeDirectory("Away.odvm", config: true, in: root.appendingPathComponent("Elsewhere", isDirectory: true))
        let model = makeModel()
        model.load()
        XCTAssertTrue(model.open(bundle: away))
        XCTAssertEqual(model.machines.count, 1)
        model.refresh()
        XCTAssertEqual(model.machines.count, 1)
        XCTAssertEqual(try Data(contentsOf: indexURL), newer, "a newer index is not rewritten")
    }

    func testDeletedOpenedBundleDoesNotComeBackOnRefresh() throws {
        let away = try makeDirectory("Away.odvm", config: true, in: root.appendingPathComponent("Elsewhere", isDirectory: true))
        let model = makeModel()
        model.load()
        XCTAssertTrue(model.open(bundle: away))
        try model.delete(try XCTUnwrap(model.machines.first), deleteFiles: false)
        model.refresh()
        XCTAssertTrue(model.machines.isEmpty)
    }

    func testFilesDeletedButIndexNotWrittenIsNotAFailedDeletion() throws {
        let bundle = try makeBundle("Gone")
        let model = try makeModelWithUnwritableIndex()
        model.load()
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertNoThrow(try model.delete(machine, deleteFiles: true))
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
        XCTAssertTrue(model.machines.isEmpty)
        let expectedBanner = AppLocalization.format(
            "library.remove.partial_failure", defaultValue: "%@, but %@. It may appear again next time.", arguments: [
                localizedUI("library.files_deleted", "Machine files removed"),
                localizedFragment(ErrorCatalog.entry(for: LibraryIssue.indexWriteFailed)),
            ])
        XCTAssertEqual(model.banner, expectedBanner)
        XCTAssertNotNil(model.bannerDetails)
    }

    func testRemovalOfADirectoryThatIsAlreadyGoneIsASuccess() throws {
        XCTAssertNoThrow(try LibraryModel.removeBundleFiles(at: root.appendingPathComponent("Nowhere.odvm")))
    }

    func testDeleteAfterBundleDisappearsRequiresListOnly() throws {
        let bundle = try makeBundle("Disappeared")
        let model = makeModel()
        model.load()
        XCTAssertTrue(try model.catalog.save())
        let machine = try XCTUnwrap(model.machines.first)
        try FileManager.default.removeItem(at: bundle)

        XCTAssertThrowsError(try model.delete(machine, deleteFiles: true)) {
            XCTAssertEqual($0 as? CatalogError, .unresolvedBookmarkFiles)
        }
        XCTAssertEqual(model.machines.map(\.id), [machine.id])
        let persisted = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil) as! [String: Any]
        XCTAssertEqual((persisted["machines"] as? [Any])?.count, 1)
        try model.delete(machine, deleteFiles: false)
        XCTAssertTrue(model.machines.isEmpty)
        let after = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil) as! [String: Any]
        XCTAssertEqual((after["machines"] as? [Any])?.count, 0)
    }

    func testRefreshKeepsDisplayedOriginConnectedAcrossBookmarkRenewal() throws {
        let bundle = try makeBundle("RenewAfterRefresh")
        let model = makeModel()
        model.load()
        XCTAssertTrue(try model.catalog.save())
        let machine = try XCTUnwrap(model.machines.first)
        let original = try XCTUnwrap(machine.entry.bookmarkOrigin.bytes)
        model.refresh()
        XCTAssertTrue(try XCTUnwrap(model.machines.first) === machine, "refresh reuses the displayed controller")
        var renewed = try XCTUnwrap(model.catalog.entries.first)
        let renewedBytes = try bundle.bookmarkData(options: [.minimalBookmark], includingResourceValuesForKeys: nil, relativeTo: nil)
        XCTAssertNotEqual(original, renewedBytes)
        // Model a successful stale-bookmark renewal with distinct valid bytes.
        renewed.bookmark = renewedBytes
        model.catalog.slots = [.entry(renewed)]
        try FileManager.default.removeItem(at: indexURL)
        XCTAssertTrue(try model.catalog.save())
        XCTAssertEqual(machine.entry.bookmarkOrigin.bytes, renewedBytes)
        try FileManager.default.removeItem(at: bundle)
        try model.delete(machine, deleteFiles: false)
        XCTAssertTrue(model.machines.isEmpty)
        let root = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil) as! [String: Any]
        XCTAssertEqual((root["machines"] as? [Any])?.count, 0)
    }

    func testFileSystemFailureMappingKeepsPOSIXCodeInTechnicalDetails() {
        let underlying = NSError(domain: NSPOSIXErrorDomain, code: Int(EACCES))
        let wrapped = NSError(domain: NSCocoaErrorDomain, code: 513, userInfo: [NSUnderlyingErrorKey: underlying])
        let error = BundleRemovalError.from(wrapped)
        XCTAssertEqual(error, .io(EACCES), "the POSIX code, not the Cocoa code 513")
        XCTAssertEqual(error.description, ErrorPresentation.lowercasedFirst(ErrorCatalog.entry(for: LibraryIssue.permissionDenied).title))
        XCTAssertFalse(error.description.contains("13"), "the code is not part of the user-facing text")
        XCTAssertFalse(error.description.contains("513"))
        XCTAssertEqual(error.details?.contains("errno 13"), true)
        XCTAssertEqual(BundleRemovalError.from(NSError(domain: NSCocoaErrorDomain, code: 513)), .io(EACCES), "no underlying error: the Cocoa code is mapped")
        let busy = BundleRemovalError.from(NSError(domain: NSPOSIXErrorDomain, code: Int(EBUSY)))
        XCTAssertEqual(busy, .io(EBUSY))
        XCTAssertEqual(busy.description, ErrorPresentation.lowercasedFirst(ErrorCatalog.entry(for: LibraryIssue.fileBusy).title))
        let unknown = BundleRemovalError.from(NSError(domain: "Other", code: 7))
        XCTAssertEqual(unknown.description, ErrorPresentation.lowercasedFirst(ErrorCatalog.entry(for: LibraryIssue.fileSystemError).title))
        XCTAssertEqual(unknown.details, "Other 7")
    }

    func testCatalogErrorHeadlinesAreLocalizedWithoutPaths() {
        let notADirectory = LibraryFailure(CatalogError.notADirectory("/very/long/path"))
        XCTAssertEqual(notADirectory.text, localizedFragment(ErrorCatalog.entry(for: LibraryIssue.notADirectory)))
        XCTAssertFalse(notADirectory.text.contains("/very"))
        XCTAssertEqual(notADirectory.details?.contains("/very/long/path"), true)
        for error in [CatalogError.limitReached, .indexTooLarge, .notFound("/p"), .io(EACCES)] {
            let failure = LibraryFailure(error)
            XCTAssertEqual(failure.text, localizedFragment(ErrorCatalog.entry(for: LibraryIssue(error))))
            XCTAssertFalse(failure.text.contains("/"), "paths remain in details: \(failure.text)")
        }
    }

    func testCopiedBundleIsMarkedAsAnIdentityConflict() throws {
        let identity = UUID().uuidString.lowercased()
        for name in ["A", "B"] {
            let bundle = defaultDirectory.appendingPathComponent("\(name).odvm", isDirectory: true)
            try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
            try BundleConfigStore.write(BundleConfig(name: name, identity: identity), bundle: bundle, mode: .create)
        }
        let model = makeModel()
        model.load()
        XCTAssertEqual(model.conflictingIDs.count, 2)
    }
}

// MARK: 4. the real VMHost behind a controller (test-only profile, no guest)

final class MachineControllerRealVMHostXCTests: XCTestCase {
    private func vmhostPath() -> String? {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
                .appendingPathComponent(".build/debug/od-vmhost").path,
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    /// Runs the main run loop (the client delivers on the main queue) until the condition holds.
    private func waitUntil(_ what: String, timeout: TimeInterval = 15, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        XCTAssertTrue(condition(), "timeout waiting for: \(what)")
    }

    /// S11-11 with the real VMHost: a signal from outside (the VMHost has no sanctioned way to fault itself) is `stopped` with a reason,
    /// and the kernel has dropped the lock, so the same machine starts again without anyone cleaning anything.
    func testSignalToTheRealVMHostIsAStoppedMachineWithAReasonAndStartsAgain() throws {
        guard let path = vmhostPath() else { throw XCTSkip("od-vmhost is not built next to the tests (run `swift build` first)") }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("od-crash-\(UUID().uuidString)", isDirectory: true)
        let bundleURL = root.appendingPathComponent("Crash.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundleURL, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try BundleConfigStore.write(BundleConfig(name: "Crash"), bundle: bundleURL, mode: .create)
        let location = VMHostLocation(url: URL(fileURLWithPath: path), source: .argument, isExecutable: true)
        let status = CatalogBundleStatus.config(BundleConfigCodec.read(bundle: bundleURL))
        let machine = MachineController(entry: CatalogEntry(bundleURL: bundleURL), status: status, vmhost: location)

        machine.start()
        waitUntil("running") { machine.runState == .running && !machine.requestInFlight }
        let pid = try XCTUnwrap(machine.processID)
        XCTAssertEqual(kill(pid, SIGSEGV), 0)
        waitUntil("exit") { !machine.hasSession }

        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertEqual(machine.lastExit?.termination, .signaled(SIGSEGV))
        let killed = localizedExitEntry(.signaled(SIGSEGV))
        XCTAssertEqual(machine.crashText, expectedProcessEnded(killed))
        XCTAssertEqual(machine.notice?.actions, [.restart, .showLog])
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: bundleURL), "the kernel dropped the lock with the process")

        machine.start() // "Запустить снова"
        waitUntil("running again") { machine.runState == .running && !machine.requestInFlight }
        XCTAssertNil(machine.crashText)
        machine.stop()
        waitUntil("exit after stop") { !machine.hasSession }
        XCTAssertEqual(machine.lastExit?.termination, .exited(0))
    }

    func testLifecycleBusyAndExitOfATestOnlyMachine() throws {
        guard let path = vmhostPath() else { throw XCTSkip("od-vmhost is not built next to the tests (run `swift build` first)") }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("od-real-\(UUID().uuidString)", isDirectory: true)
        let bundleURL = root.appendingPathComponent("Real.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundleURL, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        try BundleConfigStore.write(BundleConfig(name: "Real"), bundle: bundleURL, mode: .create)
        let location = VMHostLocation(url: URL(fileURLWithPath: path), source: .argument, isExecutable: true)
        let entry = CatalogEntry(bundleURL: bundleURL)
        let status = CatalogBundleStatus.config(BundleConfigCodec.read(bundle: bundleURL))
        let machine = MachineController(entry: entry, status: status, vmhost: location)
        var seen: [MachineRunState] = []
        let observer = machine.$runState.sink { if seen.last != $0 { seen.append($0) } }
        defer { observer.cancel() }

        machine.start()
        XCTAssertEqual(machine.runState, .starting)
        waitUntil("running") { machine.runState == .running && !machine.requestInFlight }
        XCTAssertEqual(machine.allowedActions, [.pause, .stop])

        // A second controller on the same bundle gets `busy` from the VMHost (the lock is held by the first one).
        let second = MachineController(entry: entry, status: status, vmhost: location)
        second.start()
        waitUntil("busy exit") { !second.hasSession && second.lastExit != nil }
        XCTAssertEqual(second.lastExit?.isBusy, true)
        XCTAssertEqual(second.runState, .stopped)
        XCTAssertEqual(second.notice?.text, expectedStartFailure(ErrorCatalog.entry(for: ControlV2ErrorCode.busy)))
        XCTAssertEqual(machine.runState, .running, "the first machine is not touched")

        machine.pause()
        waitUntil("paused") { machine.runState == .paused && !machine.requestInFlight }
        XCTAssertEqual(machine.allowedActions, [.resume, .stop])
        machine.resume()
        waitUntil("running again") { machine.runState == .running && !machine.requestInFlight }
        machine.refresh()
        waitUntil("query answer") { machine.lastQueryText != nil }
        XCTAssertEqual(machine.lastQueryText?.contains("running"), true)
        machine.stop()
        waitUntil("exit") { !machine.hasSession }
        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertEqual(machine.lastExit?.termination, .exited(0))
        XCTAssertNil(machine.notice)
        XCTAssertEqual(seen, [.stopped, .starting, .running, .paused, .running, .stopped])
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: bundleURL), "the lock is free after the exit")
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }
}

// MARK: S11-11. crash of the VMHost, "busy" with a live process, the quit of the application

final class MachineCrashXCTests: XCTestCase {
    private var crashed: String { expectedProcessEnded(localizedExitEntry(.signaled(SIGSEGV))) }

    func testSignalWithoutStopIsStoppedWithAReasonAndOffersRestartAndLog() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.signaled(SIGSEGV))) // nobody sent STOP

        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.lastExit?.termination, .signaled(SIGSEGV))
        XCTAssertEqual(machine.crashText, crashed)
        XCTAssertEqual(machine.notice?.text, localizedTitle(localizedExitEntry(.signaled(SIGSEGV))), "the catalog's words for a signal, not an error of the guest")
        XCTAssertEqual(machine.notice?.details?.contains(localizedSignal("11")), true, "the signal is in the details")
        XCTAssertEqual(machine.notice?.actions, [.restart, .showLog])
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
        XCTAssertEqual(launcher.launches.count, 1, "no automatic restart")
    }

    func testNonZeroStatusWithoutStopIsStoppedWithTheReasonOfTheCatalog() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.exited(6)))

        XCTAssertEqual(machine.runState, .stopped)
        XCTAssertEqual(machine.crashText, expectedProcessEnded(ErrorCatalog.entry(for: ControlClientExit.Disposition.hostFailed)))
        XCTAssertEqual(machine.notice?.actions, [.restart, .showLog])
        let statusDetails = AppLocalization.format("details.process_status", defaultValue: "Process status: %@", arguments: ["6"])
        XCTAssertTrue(machine.notice?.details?.contains(statusDetails) ?? false)
        XCTAssertEqual(launcher.launches.count, 1, "no automatic restart")
    }

    func testNormalEndAfterStopIsNotACrash() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        machine.stop()
        launcher.emit(changed(.running, .stopped, request: 3))
        launcher.session.ack(.stop, kind: .stop, state: .stopped)
        launcher.emit(exitEvent(.exited(0)))

        XCTAssertNil(machine.crashText)
        XCTAssertNil(machine.notice)
    }

    func testAnEndThatTheUserAskedForIsNotACrash() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start() // the VMHost never says READY
        machine.abort()
        launcher.emit(exitEvent(.signaled(SIGTERM)))

        XCTAssertNil(machine.crashText, "SIGTERM that the user asked for")
        XCTAssertEqual(machine.notice?.actions, [], "no restart button for a process that was ended on purpose")
    }

    func testRefusedStopDoesNotMakeTheLaterCrashLookIntended() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        machine.stop()
        let report = ControlV2ErrorReport(code: ControlV2ErrorCode.shutdownTimeout.rawValue, failedKind: ControlV2Kind.stop.rawValue, state: ControlV2State.running.rawValue)
        launcher.session.complete(.stop, .failure(.refused(report)))
        launcher.emit(exitEvent(.signaled(SIGSEGV)))

        XCTAssertEqual(machine.crashText, crashed)
    }

    func testStartAgainAfterACrashClearsTheReason() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(exitEvent(.signaled(SIGSEGV)))
        machine.start()

        XCTAssertEqual(launcher.launches.count, 2, "\"Запустить снова\" is the same start as the toolbar's")
        XCTAssertNil(machine.crashText)
        XCTAssertNil(machine.notice)
        XCTAssertEqual(machine.runState, .starting)
    }

    func testWindowTextForACrash() {
        let overlay = MachineWindowModel.overlay(run: .stopped, frame: .noSignal, endReason: crashed)
        let stopped = localizedUI("display.stopped", "Stopped")
        XCTAssertEqual(overlay?.text, "\(stopped)\n\(crashed)")
        XCTAssertEqual(MachineWindowModel.overlay(run: .stopped, frame: .noSignal)?.text, stopped, "without a crash the text is as before")
    }

    // MARK: log

    func testShowLogRevealsTheFileOfTheBundle() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        var revealed: [URL] = []
        machine.logRevealer = { revealed.append($0) }
        machine.fileExists = { _ in true }
        machine.showLog()

        XCTAssertEqual(revealed.map { $0.path }, ["/x/Тест.odvm/logs/vmhost.log"])
        XCTAssertNil(machine.logNote)
    }

    func testShowLogWithoutAFileSaysThatNoLogIsKeptAndInventsNoPath() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        var revealed: [URL] = []
        machine.logRevealer = { revealed.append($0) }
        machine.fileExists = { _ in false }
        machine.showLog()

        XCTAssertTrue(revealed.isEmpty)
        let note = machine.logNote ?? ""
        XCTAssertEqual(note, localizedUI("display.log-not-kept", "No log is kept for this machine."))
        XCTAssertFalse(note.contains("/"), "no path is made up: \(note)")
    }

    // MARK: busy with a live process

    func testFailedStateOffersToEndTheLiveProcessAndNamesItsPid() {
        let launcher = FakeLauncher()
        launcher.nextPID = 4242
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(changed(.running, .failed))

        XCTAssertEqual(machine.notice?.actions, [.terminateProcess])
        XCTAssertEqual(machine.notice?.details?.contains("pid 4242"), true)
        XCTAssertTrue(machine.canTerminateProcess)
        machine.terminateProcess()
        XCTAssertEqual(launcher.session.calls.last, .terminate, "the client ends it: SIGTERM, then SIGKILL")

        launcher.emit(exitEvent(.signaled(SIGTERM)))
        XCTAssertFalse(machine.hasSession)
        XCTAssertEqual(machine.notice?.actions, [], "the button goes when the process is gone")
        XCTAssertNil(machine.crashText, "the user ended it")
        XCTAssertEqual(machine.runState, .stopped)
    }

    func testStartWhileTheOldProcessLivesIsBusyWithItsPidAndTheOfferToEndIt() {
        let launcher = FakeLauncher()
        launcher.nextPID = 4242
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(changed(.running, .stopped, request: 3)) // it said `stopped` and does not exit
        XCTAssertTrue(machine.hasSession)
        machine.start()

        XCTAssertEqual(launcher.launches.count, 1, "no second VMHost: it would meet the lock")
        XCTAssertEqual(machine.notice?.text, AppLocalization.format(
            "display.machine-busy-pid", defaultValue: "Machine is still busy with process (pid %@)", arguments: ["4242"]))
        XCTAssertEqual(machine.notice?.actions, [.terminateProcess])
        XCTAssertEqual(machine.notice?.details?.contains("busy (7)"), true)
        machine.terminateProcess()
        XCTAssertEqual(launcher.session.calls.last, .terminate)
        launcher.emit(exitEvent(.exited(0)))
        XCTAssertNil(machine.notice, "the line about the live process is out of date once it has exited")
        XCTAssertEqual(machine.allowedActions, [.start, .delete])
    }

    func testBusyWithoutAKnownPidHasNoPidAndNoButton() {
        let launcher = FakeLauncher() // the session does not know its pid
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        launcher.emit(changed(.running, .stopped, request: 3))
        machine.start()

        XCTAssertEqual(machine.notice?.text, localizedUI("display.machine-busy", "Machine is still busy with another process"))
        XCTAssertEqual(machine.notice?.actions, [])
        XCTAssertEqual(machine.notice?.details?.contains("pid"), false)
    }

    func testBusyFromTheVMHostOffersNoButton() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start()
        launcher.emit(.startRejected(.busy))
        launcher.emit(exitEvent(.exited(3), rejection: .busy))
        XCTAssertEqual(machine.notice?.actions, [], "the holder is another process: this application cannot end it")
        XCTAssertFalse(machine.canTerminateProcess)
    }

    // MARK: the quit of the application

    func testStopForQuitSendsOneStopAndWaitsForTheExit() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        runToRunning(machine, launcher)
        var ended = 0
        machine.notifyWhenProcessEnded { ended += 1 }

        XCTAssertTrue(machine.stopForQuit())
        XCTAssertEqual(launcher.session.calls.filter { $0 == .stop }.count, 1)
        XCTAssertTrue(machine.stopForQuit(), "a STOP is on its way")
        XCTAssertEqual(launcher.session.calls.filter { $0 == .stop }.count, 1, "not a second one")
        XCTAssertEqual(ended, 0)

        launcher.emit(changed(.running, .stopped, request: 3))
        launcher.session.ack(.stop, kind: .stop, state: .stopped)
        launcher.emit(exitEvent(.exited(0)))
        XCTAssertEqual(ended, 1)
        XCTAssertNil(machine.crashText)
        var late = 0
        machine.notifyWhenProcessEnded { late += 1 }
        XCTAssertEqual(late, 1, "without a process the handler runs at once")
    }

    func testStopForQuitRefusesWhenStopIsNotPossibleAndForceTerminateEndsTheProcess() {
        let launcher = FakeLauncher()
        let machine = makeController(launcher)
        machine.start() // `starting`: no STOP yet
        XCTAssertFalse(machine.stopForQuit())
        machine.forceTerminate()
        XCTAssertEqual(launcher.session.calls.last, .terminate)
        launcher.emit(exitEvent(.signaled(SIGTERM)))
        XCTAssertNil(machine.crashText, "the application ended it at the quit")
    }

    func testCanDuplicateOnlyStoppedDisklessTestProfiles() {
        let pattern = makeController(FakeLauncher())
        XCTAssertTrue(pattern.canDuplicate)
        let twoScreens = makeController(FakeLauncher(), status: makeStatus {
            $0.machineProfile = .displayTwoScreensTest
            $0.displayScreens = $0.machineProfile.screens
        })
        XCTAssertTrue(twoScreens.canDuplicate)

        let mismatchedScreens = makeController(FakeLauncher(), status: makeStatus {
            $0.machineProfile = .displayTwoScreensTest
            $0.displayScreens = 1
        })
        XCTAssertFalse(mismatchedScreens.canDuplicate)

        let windows = makeController(FakeLauncher(), status: makeStatus { $0.machineProfile = .windowsX64 })
        XCTAssertFalse(windows.canDuplicate)
        let withDisk = makeController(FakeLauncher(), status: makeStatus {
            $0.disks = [BundleDisk(location: .inBundle(name: "disk0.img"))]
        })
        XCTAssertFalse(withDisk.canDuplicate)
        let withBootMedia = makeController(FakeLauncher(), status: makeStatus { $0.bootMedia = Data([1]) })
        XCTAssertFalse(withBootMedia.canDuplicate)

        let active = makeController(FakeLauncher())
        active.start()
        XCTAssertFalse(active.canDuplicate)
    }
}
