import Combine
import Darwin
import Foundation
import ODLocalization
@testable import ODShared
import XCTest
@testable import OpenDesktop

// Execution of the plan of the "Create machine" wizard (S11-08b, Sources/App/CreateMachineExecutor.swift): the order of VM_BUNDLE 5.1, the
// rollback, `busy` at the write of `config.plist`, cancellation. No window. Scenarios with a fake session cover the refusals and `busy`;
// the scenarios with the real `od-vmhost` (test-only profile, no guest) are skipped when the binary is not built (`swift build` first).
// The default directory is a temporary one. Run: `swift test --filter CreateMachineWizard` from apps/.

private final class FakeCreationSession: CreationSession {
    var onConfigure: (ControlV2Configure) -> Result<ControlV2Reply, ControlClientError> = { _ in .success(.ack(ControlV2Ack(ackedKind: 4, state: 0))) }
    var onPrepare: (ControlV2PrepareDisk) -> Result<ControlV2Reply, ControlClientError> = { _ in .success(.ack(ControlV2Ack(ackedKind: 5, state: 0))) }
    var onStopped: () -> Void = {}
    var handler: ControlClientV2.EventHandler = { _ in }
    private(set) var calls: [String] = []

    private func deliver(_ result: Result<ControlV2Reply, ControlClientError>, to completion: @escaping ControlClientV2.Completion) {
        DispatchQueue.main.async { completion(result) }
    }

    func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion) {
        calls.append("configure")
        deliver(onConfigure(configure), to: completion)
    }

    func requestPrepareDisk(_ prepare: ControlV2PrepareDisk, completion: @escaping ControlClientV2.Completion) {
        calls.append("prepare")
        deliver(onPrepare(prepare), to: completion)
    }

    func requestStop(completion: @escaping ControlClientV2.Completion) {
        calls.append("stop")
        onStopped()
        deliver(.success(.ack(ControlV2Ack(ackedKind: 8, state: 0))), to: completion)
        DispatchQueue.main.async { [handler] in
            handler(.exited(ControlClientExit(termination: .exited(0), startRejection: nil)))
        }
    }

    func terminateSession() {
        calls.append("terminate")
        DispatchQueue.main.async { [handler] in
            handler(.exited(ControlClientExit(termination: .signaled(SIGTERM), startRejection: nil)))
        }
    }

    // Profile 128 (slice 7a). `onAttach` sees the descriptor (and closes it); `onInstall` sees the request and may emit events.
    var onAttach: (Int32) -> Result<ControlV2Reply, ControlClientError> = { Darwin.close($0); return .success(.ack(ControlV2Ack(ackedKind: 10, state: 0))) }
    var onInstall: (ControlV2PrepareInstall) -> Result<ControlV2Reply, ControlClientError> = { _ in .success(.ack(ControlV2Ack(ackedKind: 14, state: 0))) }
    /// What the fake saw of the password at the moment of the request.
    private(set) var seenInstall: [(flags: UInt16, user: [UInt8], password: [UInt8])] = []

    func requestAttachBootMedia(descriptor: Int32, completion: @escaping ControlClientV2.Completion) {
        calls.append("attach_boot_media")
        deliver(onAttach(descriptor), to: completion)
    }

    var onFinish: () -> Result<ControlV2Reply, ControlClientError> = { .success(.ack(ControlV2Ack(ackedKind: 15, state: 0))) }
    func requestFinishInstall(completion: @escaping ControlClientV2.Completion) {
        calls.append("finish_install")
        deliver(onFinish(), to: completion)
    }

    func requestPrepareInstall(_ request: ControlV2PrepareInstall, completion: @escaping ControlClientV2.Completion) {
        calls.append("prepare_install")
        seenInstall.append((request.flags, request.user, request.password.withBytes { Array($0) }))
        deliver(onInstall(request), to: completion)
    }
}

private final class CreationTestClock {
    var time: UInt64 = 0
    var scheduled: [(UInt64, () -> Void)] = []
    func schedule(_ delay: TimeInterval, _ action: @escaping () -> Void) {
        scheduled.append((time + UInt64(delay * 1_000_000_000), action))
    }
    func advance(_ seconds: TimeInterval) {
        time += UInt64(seconds * 1_000_000_000)
        while let index = scheduled.indices.filter({ scheduled[$0].0 <= time }).min(by: { scheduled[$0].0 < scheduled[$1].0 }) {
            let action = scheduled.remove(at: index).1; action()
        }
    }
}

private final class DeferredCreationSession: CreationSession {
    var handler: ControlClientV2.EventHandler = { _ in }
    var configure: ControlClientV2.Completion?
    var prepare: ControlClientV2.Completion?
    var stop: ControlClientV2.Completion?
    var calls: [String] = []
    func requestConfigure(_ value: ControlV2Configure, completion: @escaping ControlClientV2.Completion) { calls.append("configure"); configure = completion }
    func requestPrepareDisk(_ value: ControlV2PrepareDisk, completion: @escaping ControlClientV2.Completion) { calls.append("prepare"); prepare = completion }
    func requestStop(completion: @escaping ControlClientV2.Completion) { calls.append("stop"); stop = completion }
    func requestAttachBootMedia(descriptor: Int32, completion: @escaping ControlClientV2.Completion) { Darwin.close(descriptor); calls.append("attach_boot_media"); attach = completion }
    func requestPrepareInstall(_ request: ControlV2PrepareInstall, completion: @escaping ControlClientV2.Completion) { calls.append("prepare_install"); install = completion }
    func requestFinishInstall(completion: @escaping ControlClientV2.Completion) { calls.append("finish_install") }
    var attach: ControlClientV2.Completion?
    var install: ControlClientV2.Completion?
    func terminateSession() { calls.append("terminate") }
    func success(_ kind: ControlV2Kind) -> Result<ControlV2Reply, ControlClientError> {
        .success(.ack(ControlV2Ack(ackedKind: kind.rawValue, state: ControlV2State.stopped.rawValue)))
    }
    func exited() { handler(.exited(ControlClientExit(termination: .signaled(SIGKILL), startRejection: nil))) }
}

final class CreateMachineWizardXCTests: XCTestCase {
    private var root: URL!
    private var library: URL!

    override func setUpWithError() throws {
        root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("create-wizard-\(getpid())-\(UUID().uuidString)", isDirectory: true)
        library = root.appendingPathComponent("Open Desktop", isDirectory: true)
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    // MARK: helpers

    private func makeModel(name: String) -> CreateMachineModel {
        let environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { _ in 1 << 40 })
        return CreateMachineModel(environment: environment, name: name)
    }

    private func makePlan(name: String, disk: Bool, capacity: UInt64 = 1 << 20) throws -> CreateMachinePlan {
        let model = makeModel(name: name)
        model.diskEnabled = disk
        model.diskCapacityBytes = capacity
        for _ in 0..<4 { XCTAssertTrue(model.advance()) }
        return try XCTUnwrap(model.confirm())
    }

    private func realVMHost() throws -> VMHostLocation {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
                .appendingPathComponent(".build/debug/od-vmhost").path,
        ]
        guard let path = candidates.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) else {
            throw XCTSkip("od-vmhost is not built next to the tests (run `swift build` first)")
        }
        return VMHostLocation(url: URL(fileURLWithPath: path), source: .argument, isExecutable: true)
    }

    private let missingVMHost = VMHostLocation(url: URL(fileURLWithPath: "/nonexistent/od-vmhost"), source: .argument, isExecutable: false)

    private func fakeExecutor(
        plan: CreateMachinePlan,
        session: FakeCreationSession,
        availableSpace: @escaping (URL) -> UInt64? = { _ in 100 << 30 }
    ) -> CreateMachineExecutor {
        // The location is "executable" so that the fake launcher is reached; the path is never started.
        let location = VMHostLocation(url: URL(fileURLWithPath: "/fake/od-vmhost"), source: .argument, isExecutable: true)
        return CreateMachineExecutor(
            plan: plan,
            vmhost: location,
            launcher: { _, handler in
                session.handler = handler
                DispatchQueue.main.async { handler(.ready) }
                return session
            },
            availableSpace: availableSpace
        )
    }

    private func failureHeadline(_ entry: ErrorEntry) -> String {
        let title = AppLocalization.string(entry.titleKey, defaultValue: entry.title)
        return AppLocalization.format(
            "create.failure-headline",
            defaultValue: "Could not create machine: %@.",
            arguments: [ErrorPresentation.lowercasedFirst(title)])
    }

    private func deferredExecutor(name: String) throws -> (CreateMachineExecutor, DeferredCreationSession, CreationTestClock, URL) {
        let plan = try makePlan(name: name, disk: true)
        let session = DeferredCreationSession(); let clock = CreationTestClock()
        let location = VMHostLocation(url: URL(fileURLWithPath: "/fake/od-vmhost"), source: .argument, isExecutable: true)
        let policy = CreationDeadlinePolicy(ready: 1, configure: 1, prepareDisk: 1, stop: 1, exit: 1, reap: 1)
        let executor = CreateMachineExecutor(plan: plan, vmhost: location, launcher: { _, handler in
            session.handler = handler; return session
        }, availableSpace: { _ in 100 << 30 }, deadlinePolicy: policy, now: { clock.time }, schedule: clock.schedule)
        executor.start()
        return (executor, session, clock, plan.bundleURL)
    }

    func testDefaultCreationDeadlinePolicy() {
        let policy = CreationDeadlinePolicy()
        XCTAssertEqual(policy.ready, 15); XCTAssertEqual(policy.configure, 10); XCTAssertEqual(policy.prepareDisk, 120)
        XCTAssertEqual(policy.stop, 5); XCTAssertEqual(policy.exit, 5); XCTAssertEqual(policy.reap, 5)
    }

    func testEachHelperDeadlineRejectsLateRepliesAndWaitsForExit() throws {
        for step in 0...4 {
            let (executor, session, clock, bundle) = try deferredExecutor(name: "Timeout\(step)")
            if step >= 1 { session.handler(.ready) }
            if step >= 2 { session.configure?(session.success(.configure)) }
            if step >= 3 { session.prepare?(session.success(.prepareDisk)) }
            if step >= 4 { session.stop?(session.success(.stop)) }
            let before = session.calls
            clock.advance(1)
            XCTAssertEqual(session.calls, before + ["terminate"], "step \(step)")
            XCTAssertTrue(executor.isRunning, "wait for actual exit before offering rollback")
            session.handler(.ready)
            session.configure?(session.success(.configure)); session.prepare?(session.success(.prepareDisk)); session.stop?(session.success(.stop))
            session.handler(.progress(requestKind: UInt32(ControlV2Kind.prepareDisk.rawValue), completed: 1, total: 1))
            XCTAssertEqual(session.calls, before + ["terminate"], "late events cannot advance")
            XCTAssertNil(executor.progress)
            XCTAssertFalse(exists(bundle.appendingPathComponent("config.plist")))
            session.exited()
            guard case .failed(let failure) = executor.phase else { return XCTFail("timeout should be preserved") }
            XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ClientIssue.creationTimeout)))
            XCTAssertTrue(failure.canRollback)
            clock.advance(10)
            XCTAssertEqual(session.calls, before + ["terminate"], "stale timers cannot terminate twice")
        }
    }

    func testReapDeadlineDisablesRollbackAndLateExitCannotChangeFailure() throws {
        let (executor, session, clock, bundle) = try deferredExecutor(name: "NoReap")
        clock.advance(1); clock.advance(1)
        guard case .failed(let failure) = executor.phase else { return XCTFail("bounded cleanup failure") }
        XCTAssertFalse(failure.canRollback)
        XCTAssertTrue(failure.details?.contains(AppLocalization.string(
            "create.process-exit-unconfirmed", defaultValue: "Process termination has not been confirmed; removal is disabled.")) ?? false)
        XCTAssertEqual(executor.rollback(), .notAllowed)
        XCTAssertFalse(exists(bundle.appendingPathComponent("config.plist")))
        session.exited(); XCTAssertEqual(executor.phase, .failed(failure))
        XCTAssertEqual(session.calls, ["terminate"])
    }

    func testUnavailableExitDoesNotAuthorizeRollback() throws {
        let (executor, session, clock, _) = try deferredExecutor(name: "UnavailableExit")
        clock.advance(1)
        session.handler(.exited(ControlClientExit(termination: .unavailable, startRejection: nil)))
        guard case .failed(let failure) = executor.phase else { return XCTFail("expected timeout failure") }
        XCTAssertFalse(failure.canRollback)
        XCTAssertEqual(executor.rollback(), .notAllowed)
    }

    func testRepeatedFatalEventDoesNotExtendExitDeadline() throws {
        let (executor, session, clock, _) = try deferredExecutor(name: "RepeatedFatal")
        session.handler(.ready)
        let report = ControlV2ErrorReport(code: .hostFailure, failedKind: 0,
                                          flags: ControlV2ErrorReport.flagFatal, state: ControlV2State.failed.rawValue)
        session.handler(.error(report, requestID: 0))
        clock.advance(0.5)
        session.handler(.error(report, requestID: 0))
        clock.advance(0.5)
        XCTAssertEqual(session.calls, ["configure", "terminate"])
        session.exited()
        guard case .failed = executor.phase else { return XCTFail("expected fatal failure") }
    }

    func testReplyJustBeforeDeadlineCancelsOldTimerAndProgressDoesNotExtendPrepare() throws {
        let (executor, session, clock, _) = try deferredExecutor(name: "Boundary")
        clock.advance(0.9); session.handler(.ready)
        clock.advance(0.2) // READY timer has fired, but CONFIGURE still has time
        XCTAssertEqual(session.calls, ["configure"])
        session.configure?(session.success(.configure))
        clock.advance(0.9)
        session.handler(.progress(requestKind: UInt32(ControlV2Kind.prepareDisk.rawValue), completed: 1, total: 2))
        XCTAssertEqual(executor.progress?.completed, 1)
        clock.advance(0.1)
        XCTAssertEqual(session.calls, ["configure", "prepare", "terminate"], "PROGRESS must not extend the absolute deadline")
        session.exited()
        guard case .failed = executor.phase else { return XCTFail("deadline failure") }
    }

    func testReplyAtDeadlineLosesEvenWhenTimerHasNotRun() throws {
        let (executor, session, clock, bundle) = try deferredExecutor(name: "ExactDeadline")
        clock.time = 1_000_000_000 // callback wins queue ordering, but not the absolute deadline
        session.handler(.ready)
        XCTAssertEqual(session.calls, ["terminate"])
        XCTAssertTrue(executor.isRunning)
        session.handler(.ready)
        XCTAssertFalse(exists(bundle.appendingPathComponent("config.plist")))
        session.exited()
        guard case .failed(let failure) = executor.phase else { return XCTFail("deadline failure") }
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ClientIssue.creationTimeout)))
    }

    func testTimeoutTerminatesAndReapsUnresponsiveHelper() throws {
        let plan = try makePlan(name: "Unresponsive", disk: true)
        let script = root.appendingPathComponent("stuck-helper.sh")
        let marker = root.appendingPathComponent("helper-started")
        try "#!/bin/sh\ntrap '' TERM\nprintf ready > '\(marker.path)'\nexec sleep 30\n".write(to: script, atomically: true, encoding: .utf8)
        XCTAssertEqual(chmod(script.path, 0o700), 0)
        let location = VMHostLocation(url: script, source: .argument, isExecutable: true)
        let clock = CreationTestClock(); var client: ControlClientV2?; var observedExit: ControlClientExit?
        let policy = CreationDeadlinePolicy(ready: 1, configure: 1, prepareDisk: 1, stop: 1, exit: 1, reap: 5)
        let executor = CreateMachineExecutor(plan: plan, vmhost: location, launcher: { launch, handler in
            let value = try ControlClientV2.launch(launch, deliveryQueue: .main) { event in
                if case .exited(let exit) = event { observedExit = exit }
                handler(event)
            }
            client = value; return value
        }, availableSpace: { _ in 100 << 30 }, deadlinePolicy: policy, now: { clock.time }, schedule: clock.schedule)
        executor.start()
        waitUntil("helper ready for termination") { self.exists(marker) }
        let pid = try XCTUnwrap(client?.processID)
        clock.advance(1)
        XCTAssertTrue(executor.isRunning, "timeout itself is not evidence of reaping")
        waitUntil("helper reaped", timeout: 5) { if case .failed = executor.phase { return true }; return false }
        guard case .failed(let failure) = executor.phase else { return XCTFail("timeout failure") }
        XCTAssertEqual(observedExit?.termination, .signaled(SIGKILL))
        XCTAssertTrue(failure.canRollback, "rollback becomes available only after reaped exit")
        XCTAssertEqual(kill(pid, 0), -1)
        XCTAssertEqual(errno, ESRCH)
        XCTAssertFalse(exists(plan.bundleURL.appendingPathComponent("config.plist")))
    }

    private func waitUntil(_ what: String, timeout: TimeInterval = 20, _ condition: () -> Bool) {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        XCTAssertTrue(condition(), "timeout waiting for: \(what)")
    }

    private func isFinished(_ executor: CreateMachineExecutor) -> Bool {
        switch executor.phase {
        case .succeeded, .failed: return true
        default: return false
        }
    }

    private func names(_ directory: URL) -> [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: directory.path)) ?? []).sorted()
    }

    private func exists(_ url: URL) -> Bool {
        var info = stat()
        return lstat(url.path, &info) == 0
    }

    /// A pre-existing machine of the user in the default directory: the creation must not touch it.
    private func makeExistingMachine() throws -> (url: URL, config: Data) {
        let url = library.appendingPathComponent("Existing.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        try BundleConfigStore.write(BundleConfig(name: "Existing"), bundle: url, mode: .create)
        return (url, try Data(contentsOf: url.appendingPathComponent("config.plist")))
    }

    private func assertUntouched(_ existing: (url: URL, config: Data), file: StaticString = #filePath, line: UInt = #line) throws {
        XCTAssertEqual(try Data(contentsOf: existing.url.appendingPathComponent("config.plist")), existing.config, "the existing machine is not changed", file: file, line: line)
        XCTAssertEqual(names(existing.url), ["config.plist", "lock"], file: file, line: line)
    }

    // MARK: 1. the full scenario with the real VMHost

    func testCreatesAMachineWithADiskThroughTheRealVMHost() throws {
        let vmhost = try realVMHost()
        let existing = try makeExistingMachine()
        let plan = try makePlan(name: "Real Disk", disk: true, capacity: 1 << 20)
        let executor = CreateMachineExecutor(plan: plan, vmhost: vmhost, availableSpace: { _ in 100 << 30 })
        var phases: [CreateMachineExecutor.Phase] = []
        var configSeenEarly = false
        let observer = executor.$phase.sink { phase in
            if phases.last != phase { phases.append(phase) }
            if phase != .running(.writingConfig), phase != .succeeded, FileManager.default.fileExists(atPath: plan.bundleURL.appendingPathComponent("config.plist").path) {
                configSeenEarly = true // VM_BUNDLE 5.1: `config.plist` is the last file
            }
        }
        defer { observer.cancel() }
        var lastProgress: (completed: UInt64, total: UInt64)?
        let progressObserver = executor.$progress.sink { if let value = $0 { lastProgress = value } }
        defer { progressObserver.cancel() }

        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        XCTAssertEqual(executor.phase, .succeeded, "\(executor.phase)")
        XCTAssertFalse(configSeenEarly, "config.plist did not exist before the last step")
        XCTAssertEqual(phases, [.idle, .running(.directories), .running(.startingHost), .running(.configuring), .running(.preparingDisk),
                                .running(.stopping), .running(.writingConfig), .succeeded])
        XCTAssertEqual(lastProgress?.completed, 1 << 20)
        XCTAssertEqual(lastProgress?.total, 1 << 20, "the final PROGRESS: completed == total")

        // The files: the directories, `lock`, the image of the requested size, `config.plist` with `disks`.
        let bundle = plan.bundleURL
        XCTAssertEqual(bundle.lastPathComponent, "Real Disk.odvm")
        XCTAssertTrue(names(bundle).contains("lock"))
        for directory in CreateMachineExecutor.subdirectories { XCTAssertTrue(exists(bundle.appendingPathComponent(directory)), directory) }
        let image = bundle.appendingPathComponent("disks/disk0.img")
        let attributes = try FileManager.default.attributesOfItem(atPath: image.path)
        XCTAssertEqual((attributes[.size] as? NSNumber)?.uint64Value, 1 << 20)
        guard case .valid(let config) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("config.plist is not valid") }
        XCTAssertEqual(config.name, "Real Disk")
        XCTAssertEqual(config.disks.map(\.location), [.inBundle(name: "disk0.img")])
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: bundle), "the lock is free: no VMHost, no writer")
        try assertUntouched(existing)

        // The bundle goes to the library.
        let catalog = Catalog(indexURL: root.appendingPathComponent("Library.plist"), defaultDirectory: library)
        let libraryModel = LibraryModel(catalog: catalog, vmhost: vmhost)
        libraryModel.load()
        XCTAssertTrue(libraryModel.open(bundle: bundle))
        XCTAssertTrue(libraryModel.machines.contains { $0.displayName == "Real Disk" })
        XCTAssertEqual(libraryModel.selected?.displayName, "Real Disk")
    }

    func testCreatesAMachineWithoutADiskAndStartsNoVMHost() throws {
        let plan = try makePlan(name: "No Disk", disk: false)
        XCTAssertNil(plan.disk)
        var launched = false
        let executor = CreateMachineExecutor(plan: plan, vmhost: missingVMHost) { _, _ in
            launched = true
            throw NSError(domain: "test", code: 1)
        }
        executor.start()
        XCTAssertEqual(executor.phase, .succeeded, "a machine without a disk needs no VMHost: no run loop is needed")
        XCTAssertFalse(launched, "VM_BUNDLE 5.1 step 3 is skipped")
        guard case .valid(let config) = BundleConfigCodec.read(bundle: plan.bundleURL) else { return XCTFail("config.plist is not valid") }
        XCTAssertTrue(config.disks.isEmpty)
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: plan.bundleURL))
    }

    // MARK: 2. a refusal of PREPARE_DISK: the rollback of this run only

    func testRealVMHostRefusesTheDiskAndTheRollbackRemovesOnlyWhatThisRunCreated() throws {
        let vmhost = try realVMHost()
        let existing = try makeExistingMachine()
        var plan = try makePlan(name: "Refused", disk: true)
        plan.disk?.capacityBytes = 100 // not a multiple of 512: the VMHost answers `invalid_argument`; the model would not let it pass
        let executor = CreateMachineExecutor(plan: plan, vmhost: vmhost, availableSpace: { _ in 100 << 30 })
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .prepareDisk)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ControlV2ErrorCode.invalidArgument)))
        XCTAssertNil(failure.headline.range(of: "[a-z]+_[a-z_]+", options: .regularExpression), "no code name in the headline")
        XCTAssertEqual(failure.details?.contains("invalid_argument"), true, "the code is in the details")
        XCTAssertFalse(failure.canRetry)
        XCTAssertTrue(failure.canRollback)
        XCTAssertFalse(exists(plan.bundleURL.appendingPathComponent("config.plist")), "the machine does not exist without config.plist")
        XCTAssertFalse(exists(plan.bundleURL.appendingPathComponent("disks/disk0.img")))
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: plan.bundleURL), "the VMHost has exited")

        // Nothing is deleted before the confirmation: the window calls `rollback()` after its dialog.
        XCTAssertTrue(exists(plan.bundleURL.appendingPathComponent("disks")))
        guard case .done(let removed, let remaining) = executor.rollback() else { return XCTFail("rollback") }
        XCTAssertTrue(removed.contains("disks/") && removed.contains("firmware/") && removed.contains("tpm/") && removed.contains("snapshots/"), "\(removed)")
        XCTAssertFalse(removed.contains(plan.bundleURL.lastPathComponent), "the directory that holds `lock` stays")
        XCTAssertTrue(remaining.contains("lock"), "\(remaining)")
        XCTAssertTrue(exists(plan.bundleURL.appendingPathComponent("lock")), "the rollback never deletes `lock`")
        XCTAssertFalse(exists(plan.bundleURL.appendingPathComponent("disks")))
        try assertUntouched(existing)
        XCTAssertEqual(executor.rollback(), .notAllowed, "once")
        XCTAssertEqual(names(library), ["Existing.odvm", "Refused.odvm"])
    }

    func testDuplicateDiskNameRefusedByAFakeSessionLeavesTheExistingImageAndTheMachineAlone() throws {
        let existing = try makeExistingMachine()
        let plan = try makePlan(name: "Dup", disk: true)
        let session = FakeCreationSession()
        let report = ControlV2ErrorReport(code: .diskExists, failedKind: UInt16(ControlV2Kind.prepareDisk.rawValue), state: ControlV2State.stopped.rawValue)
        session.onPrepare = { _ in .failure(.refused(report, requestID: 42)) }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .prepareDisk)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ControlV2ErrorCode.diskExists)))
        XCTAssertTrue(failure.details?.contains("\(AppLocalization.string("details.request", defaultValue: "Request:")) 42") ?? false)
        XCTAssertFalse(failure.headline.contains("42"))
        XCTAssertEqual(session.calls, ["configure", "prepare", "stop"], "the session is closed with STOP after a refusal")
        XCTAssertTrue(failure.canRollback)
        XCTAssertEqual(executor.createdDirectories.count, 1 + CreateMachineExecutor.subdirectories.count)
        guard case .done(_, let remaining) = executor.rollback() else { return XCTFail("rollback") }
        XCTAssertEqual(remaining, ["lock"])
        XCTAssertEqual(names(plan.bundleURL), ["lock"])
        try assertUntouched(existing)
    }

    /// S11-12: free space of the volume is checked before `PREPARE_DISK`. Below the hard threshold no image is asked for and the session is
    /// closed with `STOP`; the failure is the catalog's, and what this run created is offered for the rollback as after any refusal.
    func testLowSpaceBeforePrepareDiskRefusesWithoutAskingForAnImage() throws {
        let plan = try makePlan(name: "Tight", disk: true)
        let session = FakeCreationSession()
        let location = VMHostLocation(url: URL(fileURLWithPath: "/fake/od-vmhost"), source: .argument, isExecutable: true)
        let executor = CreateMachineExecutor(plan: plan, vmhost: location, launcher: { _, handler in
            session.handler = handler
            DispatchQueue.main.async { handler(.ready) }
            return session
        }, availableSpace: { _ in 100 << 20 })
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .prepareDisk)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: HostConditionIssue.diskSpacePrepareRefused)))
        XCTAssertEqual(session.calls, ["configure", "stop"], "PREPARE_DISK is not sent")
        let freeSpace = CreateMachineModel.format(100 << 20)
        let criticalDetails = AppLocalization.format(
            "create.disk-space-critical",
            defaultValue: "Free space on the volume: %@; critical threshold: %@",
            arguments: [freeSpace, CreateMachineModel.format(1 << 30)])
        XCTAssertTrue(failure.details?.contains(criticalDetails) == true, failure.details ?? "")
        XCTAssertFalse(FileManager.default.fileExists(atPath: plan.bundleURL.appendingPathComponent("disks/disk0.img").path))
    }

    func testRollbackIsRefusedWhenTheLockCannotBeTakenAndDeletesNothing() throws {
        let plan = try makePlan(name: "Held", disk: true)
        let session = FakeCreationSession()
        session.onPrepare = { _ in
            .failure(.refused(ControlV2ErrorReport(code: .ioError, failedKind: 5, state: ControlV2State.stopped.rawValue, aux0: UInt64(EIO))))
        }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed = executor.phase else { return XCTFail("\(executor.phase)") }
        let before = names(plan.bundleURL)
        let held = try BundleWriterLock.acquire(bundle: plan.bundleURL) // another process holds the lock
        defer { held.release() }
        XCTAssertEqual(executor.rollback(), .refused(lock: .busy))
        XCTAssertEqual(names(plan.bundleURL), before, "nothing is deleted without the lock")
    }

    // MARK: 3. `busy` at step 4

    func testBusyAtTheWriteOfConfigDeletesNothingAndTheRetrySucceeds() throws {
        let plan = try makePlan(name: "Busy", disk: true)
        let session = FakeCreationSession()
        let image = plan.bundleURL.appendingPathComponent("disks/disk0.img")
        let imageBytes = Data(repeating: 0xAB, count: 4096)
        var foreignLock: BundleWriterLock?
        session.onPrepare = { _ in
            try? imageBytes.write(to: image) // what the VMHost would have created
            return .success(.ack(ControlV2Ack(ackedKind: 5, state: 0)))
        }
        session.onStopped = {
            // The VMHost has released the lock; another process (or a probe) takes it before the writer does.
            foreignLock = try? BundleWriterLock.acquire(bundle: plan.bundleURL)
        }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        XCTAssertNotNil(foreignLock, "the foreign lock was taken")
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .writeConfig)
        XCTAssertTrue(failure.canRetry)
        XCTAssertFalse(failure.canRollback, "busy: nothing may be deleted (VM_BUNDLE 5.1)")
        XCTAssertTrue(failure.hint.contains(AppLocalization.string(
            "library.creation_retry_needed.action", defaultValue: "Retry the operation.")), failure.hint)
        XCTAssertEqual(executor.rollback(), .notAllowed)
        let after = names(plan.bundleURL)
        XCTAssertEqual(after, ["disks", "firmware", "lock", "logs", "snapshots", "tpm"])
        XCTAssertEqual(try Data(contentsOf: image), imageBytes, "the image stays")
        XCTAssertFalse(exists(plan.bundleURL.appendingPathComponent("config.plist")))

        foreignLock?.release()
        executor.retryWriteConfig()
        XCTAssertEqual(executor.phase, .succeeded)
        guard case .valid(let config) = BundleConfigCodec.read(bundle: plan.bundleURL) else { return XCTFail("config.plist is not valid") }
        XCTAssertEqual(config.disks.count, 1)
        XCTAssertEqual(try Data(contentsOf: image), imageBytes)
    }

    // MARK: 4. refusals before or at the first step; cancellation

    func testExistingDirectoryIsAnErrorAndItIsNeverTouched() throws {
        let existing = try makeExistingMachine()
        // The plan is built by hand: the model refuses the name `Existing` already at the first step.
        var plan = try makePlan(name: "Other", disk: false)
        plan.bundleURL = existing.url
        let executor = CreateMachineExecutor(plan: plan, vmhost: missingVMHost) { _, _ in XCTFail("no VMHost"); throw NSError(domain: "t", code: 0) }
        executor.start()
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .directories)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: LibraryIssue.creationDirectoryExists)))
        XCTAssertFalse(failure.canRollback)
        XCTAssertTrue(executor.createdDirectories.isEmpty, "nothing is claimed that this run did not create")
        XCTAssertEqual(executor.rollback(), .notAllowed)
        try assertUntouched(existing)
    }

    func testMissingVMHostFailsBeforeAnythingIsCreated() throws {
        let plan = try makePlan(name: "NoHost", disk: true)
        let executor = CreateMachineExecutor(plan: plan, vmhost: missingVMHost)
        executor.start()
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .preparation)
        XCTAssertFalse(failure.canRollback)
        XCTAssertFalse(exists(plan.bundleURL), "no directory was created")
        XCTAssertEqual(names(library), [])
    }

    func testCancelAtAnyStepCreatesNothing() throws {
        let missingLibrary = root.appendingPathComponent("Never Created", isDirectory: true)
        for stop in 0..<5 {
            let environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: missingLibrary, availableSpace: { _ in 1 << 40 })
            let model = CreateMachineModel(environment: environment, name: "Cancelled")
            model.diskEnabled = true
            for _ in 0..<stop { XCTAssertTrue(model.advance()) }
            model.cancel()
            XCTAssertEqual(model.phase, .cancelled)
            XCTAssertNil(model.confirm(), "a cancelled wizard returns no plan")
            XCTAssertFalse(exists(missingLibrary), "step \(stop): the wizard created no directory")
        }
        XCTAssertEqual(names(library), [])
    }

    // MARK: profile windows-x64 (slice 7a)

    private func makeISO(named name: String = "install.iso") throws -> URL {
        let url = root.appendingPathComponent(name)
        try Data(repeating: 0x5A, count: 4096).write(to: url)
        return url
    }

    /// The plan of the wizard for the profile, walked through the real model (an injected picker; the bookmark is plain: no sandbox here).
    private func makeWindowsPlan(
        name: String, mode: InstallMode, account: ManualAccount = .default, user: String = "od8", password: String = "pw-1",
        vcpuCount: Int = 2
    ) throws -> CreateMachinePlan {
        let iso = try makeISO()
        var environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { _ in 1 << 40 })
        environment.pickISO = { iso }
        environment.makeBookmark = { try $0.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) }
        let model = CreateMachineModel(environment: environment, name: name)
        model.profile = .windowsX64
        model.vcpuCount = vcpuCount
        model.installMode = mode
        model.manualAccount = account
        XCTAssertTrue(model.advance()) // name
        XCTAssertTrue(model.advance()) // profile
        XCTAssertEqual(model.currentStep, .iso)
        model.chooseISO()
        XCTAssertTrue(model.advance()) // iso
        if model.asksAccount {
            XCTAssertEqual(model.currentStep, .account)
            model.userName = user; model.password = password; model.passwordConfirmation = password
            XCTAssertTrue(model.advance())
        }
        XCTAssertEqual(model.currentStep, .memory)
        XCTAssertTrue(model.advance()); XCTAssertTrue(model.advance())
        XCTAssertEqual(model.currentStep, .summary)
        let plan = try XCTUnwrap(model.confirm())
        XCTAssertEqual(model.password, "", "the model does not keep the password after confirm()")
        XCTAssertEqual(model.passwordConfirmation, "")
        return plan
    }

    func testWindowsUnattendedCreationOrderConfigAndWipedPassword() throws {
        let plan = try makeWindowsPlan(name: "Win", mode: .unattended)
        XCTAssertEqual(plan.config.machineProfile, .windowsX64)
        XCTAssertEqual(plan.config.disks.count, 1)
        XCTAssertNotNil(plan.config.bootMedia)
        XCTAssertEqual(plan.disk?.name, "system.raw")
        XCTAssertEqual(plan.disk?.capacityBytes, 64 << 30)
        let session = FakeCreationSession()
        var attached = false
        session.onAttach = { fd in
            var info = stat()
            attached = fstat(fd, &info) == 0 && (info.st_mode & S_IFMT) == S_IFREG
            Darwin.close(fd)
            return .success(.ack(ControlV2Ack(ackedKind: 10, state: 0)))
        }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        XCTAssertEqual(executor.phase, .succeeded)
        XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "prepare", "prepare_install", "stop"])
        XCTAssertTrue(attached, "the ISO descriptor is a regular file")
        XCTAssertEqual(session.seenInstall.count, 1)
        XCTAssertEqual(session.seenInstall[0].flags, 0)
        XCTAssertEqual(session.seenInstall[0].user, Array("od8".utf8))
        XCTAssertEqual(session.seenInstall[0].password, Array("pw-1".utf8))
        XCTAssertTrue(try XCTUnwrap(plan.install?.password).isWiped, "the secret is wiped when the creation ends")
        // config.plist is the last file and holds no password; the profile and the bookmark are there.
        let written = try Data(contentsOf: plan.bundleURL.appendingPathComponent("config.plist"))
        XCTAssertNil(String(data: written, encoding: .isoLatin1)?.range(of: "pw-1"))
        guard case .valid(let config) = BundleConfigCodec.read(bundle: plan.bundleURL) else { return XCTFail("config.plist") }
        XCTAssertEqual(config.machineProfile, .windowsX64)
        XCTAssertEqual(config.vcpuCount, 2)
        XCTAssertNotNil(config.bootMedia)
    }

    func testWindowsFourCoreSelectionIsSentAndStored() throws {
        let plan = try makeWindowsPlan(name: "Win-4", mode: .manual, account: .none, vcpuCount: 4)
        XCTAssertEqual(plan.config.vcpuCount, 4)
        XCTAssertEqual(plan.creationConfigure.vcpuCount, 4)

        let session = FakeCreationSession()
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the four-core creation") { isFinished(executor) }
        XCTAssertEqual(executor.phase, .succeeded)
        guard case .valid(let saved) = BundleConfigCodec.read(bundle: plan.bundleURL) else { return XCTFail("config.plist") }
        XCTAssertEqual(saved.vcpuCount, 4)
    }

    func testWindowsManualCreationSendsTheManualFlagWithOrWithoutAccount() throws {
        for (account, hasName) in [(ManualAccount.local, true), (.none, false)] {
            let plan = try makeWindowsPlan(name: "Manual-\(account)", mode: .manual, account: account)
            let session = FakeCreationSession()
            let executor = fakeExecutor(plan: plan, session: session)
            executor.start()
            waitUntil("the end of the creation") { isFinished(executor) }
            XCTAssertEqual(executor.phase, .succeeded, "\(account)")
            XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "prepare", "prepare_install", "stop"])
            XCTAssertEqual(session.seenInstall[0].flags, ControlV2PrepareInstall.flagManual)
            XCTAssertEqual(session.seenInstall[0].user, hasName ? Array("od8".utf8) : [])
            XCTAssertEqual(session.seenInstall[0].password, hasName ? Array("pw-1".utf8) : [])
        }
    }

    func testWindowsPrepareInstallRefusalRollsBackInstallFilesButNotTheDiskImage() throws {
        let plan = try makeWindowsPlan(name: "Refused", mode: .unattended)
        let session = FakeCreationSession()
        let bundle = plan.bundleURL
        session.onInstall = { _ in
            // What the VMHost of this run had made by then.
            let fm = FileManager.default
            try? fm.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
            fm.createFile(atPath: bundle.appendingPathComponent("install/media.raw").path, contents: Data([1]))
            fm.createFile(atPath: bundle.appendingPathComponent("firmware/nvram.bin").path, contents: Data([1]))
            fm.createFile(atPath: bundle.appendingPathComponent("tpm/state.bin").path, contents: Data([1]))
            let report = ControlV2ErrorReport(code: .mediaInvalid, failedKind: 14, state: ControlV2State.stopped.rawValue)
            return .failure(.refused(report, requestID: 9))
        }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .prepareInstall)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ControlV2ErrorCode.mediaInvalid)))
        XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "prepare", "prepare_install", "stop"], "a refusal ends with STOP")
        XCTAssertTrue(try XCTUnwrap(plan.install?.password).isWiped)
        XCTAssertFalse(exists(bundle.appendingPathComponent("config.plist")), "no config.plist: there is no machine")
        XCTAssertTrue(failure.canRollback)
        guard case .done(let removed, _) = executor.rollback() else { return XCTFail("rollback") }
        XCTAssertTrue(removed.contains("install/"), "\(removed)")
        XCTAssertFalse(exists(bundle.appendingPathComponent("install")))
        XCTAssertFalse(exists(bundle.appendingPathComponent("firmware/nvram.bin")))
        XCTAssertFalse(exists(bundle.appendingPathComponent("tpm/state.bin")))
        XCTAssertEqual(names(bundle), ["lock"])
    }

    func testWindowsAttachRefusalStopsBeforeAnyDiskIsAsked() throws {
        let plan = try makeWindowsPlan(name: "NoISO", mode: .manual, account: .none)
        let session = FakeCreationSession()
        let report = ControlV2ErrorReport(code: .invalidArgument, failedKind: 10, state: ControlV2State.stopped.rawValue)
        session.onAttach = { Darwin.close($0); return .failure(.refused(report, requestID: 5)) }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end of the creation") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertEqual(failure.step, .attachMedia)
        XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "stop"])
        XCTAssertTrue(session.seenInstall.isEmpty)
    }

    func testWindowsProgressOfPrepareInstallAndSilenceLimit() throws {
        let plan = try makeWindowsPlan(name: "Silent", mode: .manual, account: .none)
        let session = DeferredCreationSession(); let clock = CreationTestClock()
        let location = VMHostLocation(url: URL(fileURLWithPath: "/fake/od-vmhost"), source: .argument, isExecutable: true)
        var policy = CreationDeadlinePolicy(ready: 1, configure: 1, prepareDisk: 1, stop: 1, exit: 1, reap: 1)
        policy.installSilence = 1
        let executor = CreateMachineExecutor(plan: plan, vmhost: location, launcher: { _, handler in
            session.handler = handler; return session
        }, availableSpace: { _ in 100 << 30 }, deadlinePolicy: policy, now: { clock.time }, schedule: clock.schedule)
        executor.start()
        session.handler(.ready)
        session.configure?(session.success(.configure))
        session.attach?(session.success(.attachResource))
        session.prepare?(session.success(.prepareDisk))
        XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "prepare", "prepare_install"])
        let kind = UInt32(ControlV2Kind.prepareInstall.rawValue)
        clock.advance(0.6)
        session.handler(.installPhase(ControlV2InstallPhase(.preparing, step: 2, attempt: 1), requestID: 4))
        session.handler(.progress(requestKind: kind, completed: 5, total: 10))
        XCTAssertEqual(executor.progress?.completed, 5)
        XCTAssertEqual(executor.installPhase?.step, 2)
        clock.advance(0.6)
        XCTAssertEqual(session.calls.last, "prepare_install", "a sign of life moved the silence limit")
        clock.advance(0.5)
        XCTAssertEqual(session.calls.last, "terminate", "no sign of life for the whole limit: the VMHost is taken as hung")
    }

    private func makeExistingWindowsMachine(phase: InstallState.Phase, mode: InstallMode) throws -> (CreateMachinePlan, URL) {
        let created = try makeWindowsPlan(name: "Existing-\(phase.rawValue)-\(mode.rawValue)", mode: mode, account: .none)
        let bundle = created.bundleURL
        for name in ["disks", "logs", "firmware", "tpm", "snapshots"] {
            try FileManager.default.createDirectory(at: bundle.appendingPathComponent(name), withIntermediateDirectories: true)
        }
        try BundleConfigStore.write(created.config, bundle: bundle, mode: .create)
        return (created, bundle)
    }

    func testRepeatInstallationSendsOnlyConfigureMediaAndPrepareInstall() throws {
        let (created, bundle) = try makeExistingWindowsMachine(phase: .failed, mode: .unattended)
        let before = try Data(contentsOf: bundle.appendingPathComponent("config.plist"))
        let retry = InstallRetryModel(bundleURL: bundle, config: created.config, mode: .unattended, pickISO: { nil }, resolveBookmark: { _ in nil })
        XCTAssertFalse(retry.canConfirm, "the ISO is chosen again when the bookmark cannot be resolved")
        XCTAssertTrue(retry.issues.contains { $0.contains("ISO") })
        let iso = try makeISO(named: "replacement.iso")
        let picking = InstallRetryModel(bundleURL: bundle, config: created.config, mode: .unattended, pickISO: { iso },
                                        resolveBookmark: { _ in nil }, makeBookmark: { _ in Data("replacement-bookmark".utf8) })
        picking.chooseISO()
        XCTAssertFalse(picking.canConfirm, "the password is asked again")
        picking.userName = "od8"; picking.password = "again"; picking.passwordConfirmation = "again"
        XCTAssertTrue(picking.canConfirm)
        let plan = try XCTUnwrap(picking.makePlan())
        XCTAssertEqual(picking.password, "")
        XCTAssertTrue(plan.reprepare)
        let session = FakeCreationSession()
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end") { isFinished(executor) }
        XCTAssertEqual(executor.phase, .succeeded)
        XCTAssertEqual(session.calls, ["configure", "attach_boot_media", "prepare_install", "stop"], "no PREPARE_DISK, the disk exists")
        XCTAssertEqual(session.seenInstall[0].password, Array("again".utf8))
        // Only `boot_media` is rewritten (the new bookmark of the chosen ISO); nothing else of config.plist changes.
        guard case .valid(var onDisk) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("config.plist") }
        XCTAssertNotEqual(onDisk.bootMedia, created.config.bootMedia, "boot_media is the bookmark of the new ISO")
        onDisk.bootMedia = created.config.bootMedia
        XCTAssertEqual(onDisk, created.config, "the rest of config.plist is as it was")
        _ = before
        XCTAssertTrue(try XCTUnwrap(plan.install?.password).isWiped)
    }

    func testFinishInstallSendsFinishInstallInStoppedAndRollbackIsNeverOffered() throws {
        let (created, bundle) = try makeExistingWindowsMachine(phase: .installing, mode: .manual)
        let plan = CreateMachinePlan(bundleURL: bundle, config: created.config, creationConfigure: created.config.controlConfigure(),
                                     disk: nil, install: nil, reprepare: false, finishInstall: true)
        let session = FakeCreationSession()
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end") { isFinished(executor) }
        XCTAssertEqual(executor.phase, .succeeded)
        XCTAssertEqual(session.calls, ["configure", "finish_install", "stop"])
        // The target is not installed: `install_incomplete`, nothing is rolled back, the bundle is as it was.
        let refusing = FakeCreationSession()
        let report = ControlV2ErrorReport(code: .installIncomplete, failedKind: 15, state: ControlV2State.stopped.rawValue, aux0: 2)
        refusing.onFinish = { .failure(.refused(report, requestID: 3)) }
        let second = fakeExecutor(plan: plan, session: refusing)
        second.start()
        waitUntil("the end") { isFinished(second) }
        guard case .failed(let failure) = second.phase else { return XCTFail("\(second.phase)") }
        XCTAssertEqual(failure.step, .finishInstall)
        XCTAssertEqual(failure.headline, failureHeadline(ErrorCatalog.entry(for: ControlV2ErrorCode.installIncomplete)))
        XCTAssertFalse(failure.canRollback)
        XCTAssertEqual(second.rollback(), .notAllowed)
        XCTAssertTrue(exists(bundle.appendingPathComponent("config.plist")))
        XCTAssertEqual(refusing.calls, ["configure", "finish_install", "stop"])
    }

    /// Review of 7a, test 6: a refused repeat (`reprepare`) is a failure of an existing machine: `install/` and `config.plist` stay as they were,
    /// no rollback is offered, and the password is wiped.
    func testRefusedRepeatTouchesNeitherInstallNorConfigAndWipesThePassword() throws {
        let (created, bundle) = try makeExistingWindowsMachine(phase: .failed, mode: .unattended)
        let fm = FileManager.default
        try fm.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        try Data(InstallStateFixtures.v1(phase: "failed").utf8).write(to: bundle.appendingPathComponent("install/state.json"))
        try Data([1, 2, 3]).write(to: bundle.appendingPathComponent("install/media.raw"))
        let configBefore = try Data(contentsOf: bundle.appendingPathComponent("config.plist"))
        let stateBefore = try Data(contentsOf: bundle.appendingPathComponent("install/state.json"))
        let iso = try makeISO()
        let retry = InstallRetryModel(bundleURL: bundle, config: created.config, mode: .unattended, pickISO: { iso }, resolveBookmark: { _ in nil })
        retry.chooseISO()
        retry.userName = "od8"; retry.password = "again"; retry.passwordConfirmation = "again"
        let plan = try XCTUnwrap(retry.makePlan())
        XCTAssertTrue(plan.reprepare)
        let session = FakeCreationSession()
        session.onInstall = { _ in
            .failure(.refused(ControlV2ErrorReport(code: .mediaInvalid, failedKind: 14, state: ControlV2State.stopped.rawValue), requestID: 9))
        }
        let executor = fakeExecutor(plan: plan, session: session)
        executor.start()
        waitUntil("the end") { isFinished(executor) }
        guard case .failed(let failure) = executor.phase else { return XCTFail("\(executor.phase)") }
        XCTAssertFalse(failure.canRollback, "an existing machine is never rolled back")
        XCTAssertEqual(executor.rollback(), .notAllowed)
        XCTAssertTrue(try XCTUnwrap(plan.install?.password).isWiped)
        XCTAssertEqual(try Data(contentsOf: bundle.appendingPathComponent("config.plist")), configBefore)
        XCTAssertEqual(try Data(contentsOf: bundle.appendingPathComponent("install/state.json")), stateBefore)
        XCTAssertEqual(try Data(contentsOf: bundle.appendingPathComponent("install/media.raw")), Data([1, 2, 3]))
    }

    /// Contract 3: the retry sheet of a `failed` (or manual `installing`) machine sets `discard_target` in the plan; a `prepared` one does not.
    func testRetryPlanCarriesDiscardTargetOnlyForAMachineThatErasesTheTarget() throws {
        let (created, bundle) = try makeExistingWindowsMachine(phase: .failed, mode: .unattended)
        let iso = try makeISO()
        for (discards, expected) in [(true, true), (false, false)] {
            let retry = InstallRetryModel(bundleURL: bundle, config: created.config, mode: .unattended, discardsTarget: discards, pickISO: { iso }, resolveBookmark: { _ in nil })
            retry.chooseISO()
            retry.userName = "od8"; retry.password = "again"; retry.passwordConfirmation = "again"
            let plan = try XCTUnwrap(retry.makePlan())
            XCTAssertEqual(plan.install?.discardTarget, expected)
            XCTAssertEqual(plan.install?.prepareRequest().discardTarget, expected)
        }
        XCTAssertTrue(InstallMachineStatus.failed(code: nil, message: nil).needsDiscardConfirmation)
        XCTAssertTrue(InstallMachineStatus.manualInstalling.needsDiscardConfirmation)
        XCTAssertFalse(InstallMachineStatus.prepared.needsDiscardConfirmation)
        XCTAssertFalse(InstallMachineStatus.installed.needsDiscardConfirmation)
    }

    /// Review of 7a, test 7: cancelling at the steps of the ISO and of the account leaves no password in the model, and `confirm()` gives no plan.
    func testCancelAtTheIsoAndAccountStepsClearsThePassword() throws {
        let iso = try makeISO()
        for stopAt in [CreateMachineStep.iso, .account] {
            var environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { _ in 1 << 40 })
            environment.pickISO = { iso }
            environment.makeBookmark = { try $0.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) }
            let model = CreateMachineModel(environment: environment, name: "Cancel-\(stopAt)")
            model.profile = .windowsX64
            model.installMode = .unattended
            XCTAssertTrue(model.advance()); XCTAssertTrue(model.advance())
            XCTAssertEqual(model.currentStep, .iso)
            model.chooseISO()
            model.userName = "od8"; model.password = "secret-1"; model.passwordConfirmation = "secret-1"
            if stopAt == .account {
                XCTAssertTrue(model.advance())
                XCTAssertEqual(model.currentStep, .account)
            }
            model.cancel()
            XCTAssertEqual(model.phase, .cancelled)
            XCTAssertEqual(model.password, "", "\(stopAt)")
            XCTAssertEqual(model.passwordConfirmation, "", "\(stopAt)")
            XCTAssertNil(model.confirm())
        }
    }

    func testFailureTextsComeFromTheCatalogOfErrors() {
        let busy = ErrorCatalog.entry(for: LibraryIssue.creationRetryNeeded)
        XCTAssertTrue(busy.retrySafe)
        XCTAssertEqual(ErrorPresentation(entry: busy, details: nil).action,
                       AppLocalization.string(busy.actionKey, defaultValue: busy.action))
        XCTAssertFalse(ErrorPresentation(entry: busy, details: nil).action.isEmpty)
        XCTAssertFalse(ErrorCatalog.entry(for: LibraryIssue.creationLockFailed).retrySafe)
        XCTAssertEqual(CreateMachineProgressView.rollbackText(.done(removed: ["disks/"], remaining: ["lock"])).contains("lock"), true)
    }
}
