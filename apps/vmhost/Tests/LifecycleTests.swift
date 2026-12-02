import Darwin
import Foundation
import XCTest
import ODShared
@testable import od_vmhost

// Unit tests of the state machine of VMHost control v2 (apps/vmhost/Sources/Lifecycle.swift, CONTROL_PROTOCOL_V2.md section 7):
// the table "state x operation", the order of checks, request IDs and the replay ring, ATTACH_RESOURCE checks. The profile is a
// fake runner: no display session, no sockets. Run with `swift test --filter LifecycleXCTests` from apps/.

private final class LifecycleTimeline { var events: [String] = [] }

private final class FakeRunner: ProfileRunner {
    var calls: [String] = []
    var failStart = false
    var failStop = false
    let timeline = LifecycleTimeline()
    private(set) var sessionAgentChannel = FakeSessionAgentChannel()

    struct Failure: Error {}

    func start(profile: UInt32, screens: Int) throws {
        calls.append("start(\(profile),\(screens))")
        timeline.events.append("start(\(profile),\(screens))")
        if failStart { throw Failure() }
    }

    func makeSessionAgentChannel() throws -> AgentByteChannel {
        timeline.events.append("acquire")
        sessionAgentChannel.timeline = timeline
        return sessionAgentChannel
    }

    func pause() { calls.append("pause") }
    func resume(reason: ControlV2Reason) { calls.append("resume(\(reason.rawValue))") }

    func stop() throws {
        calls.append("stop")
        timeline.events.append("stop")
        if failStop { throw Failure() }
    }
}

private final class FakeSessionAgentChannel: AgentByteChannel, AgentChannelReference {
    var timeline = LifecycleTimeline()
    func readFromGuest(maxCount: Int) throws -> [UInt8] { [] }
    func writeToGuest(_ bytes: [UInt8]) throws -> Int { bytes.count }
    func close() throws { timeline.events.append("release") }
}

extension FakeRunner: SessionAgentChannelProvider {}

private final class DropTestChannel: AgentByteChannel {
    var incoming: [UInt8] = []
    var outgoing: [UInt8] = []
    func readFromGuest(maxCount: Int) throws -> [UInt8] {
        let count = min(maxCount, incoming.count)
        defer { incoming.removeFirst(count) }
        return Array(incoming.prefix(count))
    }
    func writeToGuest(_ bytes: [UInt8]) throws -> Int { outgoing += bytes; return bytes.count }
    func hello() {
        func le<T: FixedWidthInteger>(_ n: T) -> [UInt8] { withUnsafeBytes(of: n.littleEndian) { Array($0) } }
        let payload = le(UInt16(1)) + le(UInt16(1)) + le(AgentCapability.fileDrop) + le(UInt32(61440)) + [2, 0] + le(UInt16(1)) + [65]
        incoming += AgentFrame(type: .hello, seq: 1, payload: payload).encoded()
    }
    func frames() -> [AgentFrame] {
        var parser = AgentStreamParser()
        parser.receiveLimit = AgentProtocol.maxPayload
        parser.append(outgoing, nowNs: 0)
        outgoing.removeAll()
        var frames: [AgentFrame] = []
        while case .frame(let frame)? = parser.next(nowNs: 0) { frames.append(frame) }
        return frames
    }
}

private final class FakeAgent: GuestAgentLink {
    var canShutdown = true
    var calls: [String] = []
    func machineStarted() { calls.append("started") }
    func machinePaused() { calls.append("paused") }
    func machineResumed() { calls.append("resumed") }
    func beginShutdown() { calls.append("beginShutdown") }
    func cancelShutdown() { calls.append("cancelShutdown") }
}

final class LifecycleXCTests: XCTestCase {
    private let gib: UInt64 = 1 << 30

    private func make(lockFailure: BundleLockFailure? = nil, memory: UInt64 = 64 << 30) -> (Lifecycle, FakeRunner) {
        let runner = FakeRunner()
        return (Lifecycle(runner: runner, lockFailure: lockFailure, hostMemoryBytes: memory), runner)
    }

    private func send(_ lifecycle: Lifecycle, _ request: ControlV2Request, id: UInt32, descriptor: Int32? = nil) throws -> LifecycleOutput {
        try lifecycle.handle(ControlV2Received(frame: ControlV2Frame(request: request, requestID: id), descriptor: descriptor))
    }

    private func responses(_ output: LifecycleOutput) throws -> [ControlV2Response] {
        try output.frames.map { try ControlV2Response.parse($0) }
    }

    private func error(_ output: LifecycleOutput) throws -> ControlV2ErrorReport {
        let all = try responses(output)
        guard all.count == 1, case .error(let report) = all[0] else {
            XCTFail("one ERROR expected, got \(all)")
            return ControlV2ErrorReport(code: 0, failedKind: 0, state: 0)
        }
        return report
    }

    /// HELLO and a valid CONFIGURE; returns the next request ID.
    private func ready(_ lifecycle: Lifecycle, configuration: ControlV2Configure = ControlV2Configure()) throws -> UInt32 {
        XCTAssertEqual(try responses(try send(lifecycle, .hello, id: 0)), [.ready(profile: 2)])
        _ = try send(lifecycle, .configure(configuration), id: 1)
        return 2
    }

    func testHandshakeAndLockFailureInsteadOfReady() throws {
        let (lifecycle, _) = make(lockFailure: .busy)
        let output = try send(lifecycle, .hello, id: 0)
        XCTAssertEqual(output.exitStatus, VMHostExitStatus.lockRejected)
        let report = try error(output)
        XCTAssertEqual(report.code, ControlV2ErrorCode.busy.rawValue)
        XCTAssertEqual(report.failedKind, 0)
        XCTAssertTrue(report.fatal)
        XCTAssertEqual(output.frames[0].requestID, 0)
        // A request before HELLO is fatal.
        XCTAssertThrowsError(try send(make().0, .query, id: 1)) { XCTAssertEqual($0 as? ControlV2FatalError, .helloExpected) }
        let (again, _) = make()
        _ = try send(again, .hello, id: 0)
        XCTAssertThrowsError(try send(again, .hello, id: 0)) { XCTAssertEqual($0 as? ControlV2FatalError, .helloRepeated) }
    }

    func testStartPauseResumeStopOrderOfFramesAndStates() throws {
        let (lifecycle, runner) = make()
        var id = try ready(lifecycle)
        func step(_ request: ControlV2Request) throws -> [ControlV2Response] {
            defer { id += 1 }
            return try responses(try send(lifecycle, request, id: id))
        }
        XCTAssertEqual(try step(.start(operationID: 0)), [
            .stateChanged(from: 1, to: 2, reason: 1), .ack(ControlV2Ack(ackedKind: 6, state: 2)),
        ])
        XCTAssertEqual(try step(.pause(reason: 2)), [
            .stateChanged(from: 2, to: 3, reason: 2), .ack(ControlV2Ack(ackedKind: 7, state: 3)),
        ])
        XCTAssertEqual(try step(.resume(reason: 3)), [
            .stateChanged(from: 3, to: 2, reason: 3), .ack(ControlV2Ack(ackedKind: 8, state: 2)),
        ])
        XCTAssertEqual(lifecycle.stateReport(), ControlV2StateReport(state: 2, flags: 1, lastReason: 3))
        let stop = try send(lifecycle, .stop(operationID: 0), id: id)
        XCTAssertEqual(try responses(stop), [
            .stateChanged(from: 2, to: 1, reason: 1), .ack(ControlV2Ack(ackedKind: 9, state: 1)),
        ])
        XCTAssertEqual(stop.exitStatus, 0)
        XCTAssertEqual(runner.calls, ["start(1,1)", "pause", "resume(3)", "stop"])
    }

    func testRefusalsDoNotChangeTheState() throws {
        let (lifecycle, runner) = make()
        _ = try send(lifecycle, .hello, id: 0)
        XCTAssertEqual(try error(try send(lifecycle, .start(operationID: 0), id: 1)).code, ControlV2ErrorCode.notConfigured.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .pause(reason: 1), id: 2)).code, ControlV2ErrorCode.invalidState.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .resume(reason: 1), id: 3)).code, ControlV2ErrorCode.invalidState.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .configure(ControlV2Configure(memoryMiB: 1)), id: 4)).aux0, 4)
        XCTAssertEqual(lifecycle.stateReport(), ControlV2StateReport(state: 1, flags: 0, lastReason: 0))
        _ = try send(lifecycle, .configure(ControlV2Configure()), id: 5)
        XCTAssertEqual(try error(try send(lifecycle, .configure(ControlV2Configure()), id: 6)).code, ControlV2ErrorCode.invalidState.rawValue)
        // A non-zero operation ID answers before the state is looked at.
        XCTAssertEqual(try error(try send(lifecycle, .start(operationID: 1), id: 7)).code, ControlV2ErrorCode.unsupportedDurability.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .shutdown(operationID: 0), id: 8)).code, ControlV2ErrorCode.invalidState.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .setClipboard(ControlV2Clipboard(generation: 1, text: [])), id: 9)).code,
                       ControlV2ErrorCode.invalidState.rawValue)
        for (offset, kind) in [ControlV2Kind.suspend, .save, .checkpoint, .restore].enumerated() {
            XCTAssertEqual(try error(try send(lifecycle, .reservedStage9(kind), id: UInt32(10 + offset))).code,
                           ControlV2ErrorCode.unsupported.rawValue, "reserved kind \(kind.rawValue)")
        }
        XCTAssertEqual(try error(try send(lifecycle, .prepareDisk(ControlV2PrepareDisk(capacityBytes: 4096, name: Array("d".utf8))), id: 14)).code,
                       ControlV2ErrorCode.unsupported.rawValue)
        _ = try send(lifecycle, .start(operationID: 0), id: 15)
        // While running: pause with a reason that belongs to RESUME, SHUTDOWN, PREPARE_DISK.
        XCTAssertEqual(try error(try send(lifecycle, .pause(reason: 3), id: 16)).code, ControlV2ErrorCode.invalidArgument.rawValue)
        // S9-06 is closed (narrowed v1): a machine without a disk and without an agent link is `unsupported_no_agent`.
        XCTAssertEqual(try error(try send(lifecycle, .shutdown(operationID: 0), id: 17)).code, ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .prepareDisk(ControlV2PrepareDisk(capacityBytes: 4096, name: Array("d".utf8))), id: 18)).code,
                       ControlV2ErrorCode.invalidState.rawValue)
        XCTAssertEqual(lifecycle.state, .running)
        XCTAssertEqual(runner.calls, ["start(1,1)"])
    }

    func testEndOfStreamBeforeHello() throws {
        // Lock taken: EOF before HELLO is an EOF in `stopped` without a request in flight (section 12.3): status 0.
        XCTAssertEqual(make().0.statusOnEndOfStream(), VMHostExitStatus.ok)
        // Lock failed: no READY and no reason were given, so EOF before HELLO is a protocol failure like garbage: status 4.
        for failure in [BundleLockFailure.busy, .invalid, .lockChanged, .io(5)] {
            XCTAssertEqual(make(lockFailure: failure).0.statusOnEndOfStream(), VMHostExitStatus.protocolError)
        }
    }

    func testMachineWithDiskAndUnsupportedDevices() throws {
        let (withDisk, runner) = make()
        var id = try ready(withDisk, configuration: ControlV2Configure(disks: [.init(name: Array("d".utf8))]))
        XCTAssertEqual(withDisk.stateReport().flags, 3)
        XCTAssertEqual(try error(try send(withDisk, .start(operationID: 0), id: id)).code, ControlV2ErrorCode.unsupportedDurability.rawValue)
        id += 1
        let stop = try send(withDisk, .stop(operationID: 0), id: id)
        XCTAssertEqual(try error(stop).code, ControlV2ErrorCode.unsupportedDurability.rawValue)
        XCTAssertNil(stop.exitStatus)
        XCTAssertTrue(runner.calls.isEmpty)
        XCTAssertEqual(withDisk.statusOnEndOfStream(), 0)

        let cases: [(ControlV2Configure, UInt64)] = [
            (ControlV2Configure(network: 1), 12), (ControlV2Configure(audio: 1), 13), (ControlV2Configure(clipboardSync: 1), 14),
            (ControlV2Configure(bootMedia: 1), 15), (ControlV2Configure(sharedFolders: [.init(guestName: Array("s".utf8))]), 17),
        ]
        for (configuration, offset) in cases {
            let (lifecycle, _) = make()
            let next = try ready(lifecycle, configuration: configuration)
            let report = try error(try send(lifecycle, .start(operationID: 0), id: next))
            XCTAssertEqual(report.code, ControlV2ErrorCode.unsupported.rawValue)
            XCTAssertEqual(report.aux0, offset)
        }
        // Memory above half of the host memory.
        let (small, _) = make(memory: 4 * gib)
        let next = try ready(small, configuration: ControlV2Configure(memoryMiB: 4096))
        let report = try error(try send(small, .start(operationID: 0), id: next))
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostMemoryExceeded.rawValue)
        XCTAssertEqual(report.aux0, 4096)
        XCTAssertEqual(report.aux1, 2048)
    }

    func testStopOfStoppedMachineHasNoStateChanged() throws {
        let (lifecycle, runner) = make()
        _ = try send(lifecycle, .hello, id: 0)
        let output = try send(lifecycle, .stop(operationID: 0), id: 1)
        XCTAssertEqual(try responses(output), [.ack(ControlV2Ack(ackedKind: 9, state: 1))])
        XCTAssertEqual(output.exitStatus, 0)
        XCTAssertTrue(runner.calls.isEmpty)
    }

    func testFailedStateOnAbiFailure() throws {
        let (lifecycle, runner) = make()
        runner.failStart = true
        let id = try ready(lifecycle)
        let output = try send(lifecycle, .start(operationID: 0), id: id)
        XCTAssertEqual(output.exitStatus, VMHostExitStatus.failed)
        let all = try responses(output)
        XCTAssertEqual(all.count, 2)
        XCTAssertEqual(all[0], .stateChanged(from: 1, to: 5, reason: 5))
        guard case .error(let report) = all[1] else { return XCTFail("fatal ERROR expected") }
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostFailure.rawValue)
        XCTAssertTrue(report.fatal)
        XCTAssertEqual(lifecycle.state, .failed)
    }

    func testStopDestroyFailureTransitionsToFatalHostFailure() throws {
        let (lifecycle, runner) = make()
        let id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id)
        runner.failStop = true

        let output = try send(lifecycle, .stop(operationID: 0), id: id + 1)
        XCTAssertEqual(output.exitStatus, VMHostExitStatus.failed)
        let all = try responses(output)
        XCTAssertEqual(all.count, 2)
        XCTAssertEqual(all[0], .stateChanged(from: 2, to: 5, reason: 5))
        guard case .error(let report) = all[1] else { return XCTFail("fatal STOP ERROR expected") }
        XCTAssertEqual(report.failedKind, ControlV2Kind.stop.rawValue)
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostFailure.rawValue)
        XCTAssertTrue(report.fatal)
        XCTAssertEqual(lifecycle.state, .failed)
    }

    func testProfile8AcquiresOwnedAgentChannelOnStartAndReleasesBeforeDestroy() throws {
        let runner = FakeRunner()
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30)
        let id = try ready(lifecycle, configuration: ControlV2Configure(machineProfile: 8, displayScreens: 1))
        XCTAssertEqual(runner.timeline.events, [])
        let started = try send(lifecycle, .start(operationID: 0), id: id)
        XCTAssertEqual(try responses(started).first, .stateChanged(from: 1, to: 2, reason: 1))
        XCTAssertEqual(runner.timeline.events, ["start(8,1)", "acquire"])
        // The test-only profile has no guest HELLO, so START does not pretend an agent is present.
        let shutdown = try send(lifecycle, .shutdown(operationID: 0), id: id + 1)
        XCTAssertEqual(try error(shutdown).code, ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        _ = try send(lifecycle, .stop(operationID: 0), id: id + 2)
        XCTAssertEqual(runner.timeline.events, ["start(8,1)", "acquire", "release", "stop"])
    }

    func testProfile8RejectsDetachedAgentInjectionBeforeCreatingSession() throws {
        let runner = FakeRunner()
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30,
                                  hasDetachedAgentInjection: true)
        let id = try ready(lifecycle, configuration: ControlV2Configure(machineProfile: 8, displayScreens: 1))
        let output = try send(lifecycle, .start(operationID: 0), id: id)
        XCTAssertEqual(try error(output).code, ControlV2ErrorCode.unsupported.rawValue)
        XCTAssertTrue(runner.calls.isEmpty)
        XCTAssertTrue(runner.timeline.events.isEmpty)
    }

    func testRequestIDsReplayConflictStaleAndSkip() throws {
        let (lifecycle, _) = make()
        let first = try ready(lifecycle) // ID 1 was CONFIGURE
        // Replay of CONFIGURE: the stored ACK with the replayed flag, no second execution.
        let replay = try responses(try send(lifecycle, .configure(ControlV2Configure(memoryMiB: 1)), id: 1))
        XCTAssertEqual(replay, [.ack(ControlV2Ack(ackedKind: 3, flags: 1, state: 1))])
        // The same ID with another kind: request_id_conflict.
        XCTAssertEqual(try error(try send(lifecycle, .pause(reason: 1), id: 1)).code, ControlV2ErrorCode.requestIDConflict.rawValue)
        // A skipped ID and ID 0 are fatal.
        XCTAssertThrowsError(try send(lifecycle, .query, id: first + 1)) { XCTAssertEqual($0 as? ControlV2FatalError, .requestIDSkipped) }
        XCTAssertThrowsError(try send(lifecycle, .query, id: 0)) { XCTAssertEqual($0 as? ControlV2FatalError, .requestIDZero) }
        // 70 more requests push ID 1 out of the ring of 64.
        var id = first
        for _ in 0..<70 {
            _ = try send(lifecycle, .query, id: id)
            id += 1
        }
        XCTAssertEqual(try error(try send(lifecycle, .configure(ControlV2Configure()), id: 1)).code, ControlV2ErrorCode.requestIDStale.rawValue)
        // A replayed QUERY is a fresh STATE.
        XCTAssertEqual(try responses(try send(lifecycle, .query, id: id - 1)), [.state(lifecycle.stateReport())])
        XCTAssertEqual(lifecycle.highestRequestID, id - 1)
    }

    func testAttachResourceChecksAndStoredDescriptors() throws {
        let (lifecycle, _) = make()
        _ = try send(lifecycle, .hello, id: 0)
        func open(_ path: String, _ flags: Int32) -> Int32 { Darwin.open(path, flags) }
        // Before CONFIGURE.
        let early = open("/dev/null", O_RDONLY)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .bootMedia)), id: 1, descriptor: early)).code,
                       ControlV2ErrorCode.notConfigured.rawValue)
        XCTAssertEqual(fcntl(early, F_GETFD), -1, "a refused descriptor is closed")
        _ = try send(lifecycle, .configure(ControlV2Configure(bootMedia: 1, disks: [.init(source: 2, writable: 1, name: [])])), id: 2)
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-test-\(getpid()).iso")
        FileManager.default.createFile(atPath: file, contents: Data(count: 2048))
        defer { try? FileManager.default.removeItem(atPath: file) }
        // The boot medium: read only, regular file.
        let wrongMode = open(file, O_RDWR)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .bootMedia)), id: 3, descriptor: wrongMode)).code,
                       ControlV2ErrorCode.invalidResource.rawValue)
        let directory = open(NSTemporaryDirectory(), O_RDONLY)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .bootMedia)), id: 4, descriptor: directory)).code,
                       ControlV2ErrorCode.invalidResource.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: 9, index: 0)), id: 5, descriptor: open(file, O_RDONLY))).code,
                       ControlV2ErrorCode.invalidResource.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .disk, index: 1)), id: 6, descriptor: open(file, O_RDWR))).code,
                       ControlV2ErrorCode.invalidResource.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .dropFile)), id: 7, descriptor: open(file, O_RDONLY))).code,
                       ControlV2ErrorCode.invalidState.rawValue)
        XCTAssertEqual(lifecycle.attachedDescriptorCount, 0)
        XCTAssertEqual(try responses(try send(lifecycle, .attachResource(.init(role: .bootMedia)), id: 8, descriptor: open(file, O_RDONLY))),
                       [.ack(ControlV2Ack(ackedKind: 4, state: 1))])
        let duplicate = open(file, O_RDONLY)
        let conflict = try error(try send(lifecycle, .attachResource(.init(role: .bootMedia)), id: 9, descriptor: duplicate))
        XCTAssertEqual(conflict.code, ControlV2ErrorCode.resourceConflict.rawValue)
        XCTAssertEqual(fcntl(duplicate, F_GETFD), -1)
        // A writable disk needs a read-write descriptor.
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .disk, index: 0)), id: 10, descriptor: open(file, O_RDONLY))).code,
                       ControlV2ErrorCode.invalidResource.rawValue)
        XCTAssertEqual(try responses(try send(lifecycle, .attachResource(.init(role: .disk, index: 0)), id: 11, descriptor: open(file, O_RDWR))),
                       [.ack(ControlV2Ack(ackedKind: 4, state: 1))])
        XCTAssertEqual(lifecycle.attachedDescriptorCount, 2)
        lifecycle.closeAttachedDescriptors()
        XCTAssertEqual(lifecycle.attachedDescriptorCount, 0)
    }

    func testDropFileQueueRequiresNegotiationAndHasBoundedDescriptors() throws {
        let channel = DropTestChannel()
        var config = AgentService.Configuration()
        config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent)
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-drop-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 1_048_576))
        defer { try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        let rejected = Darwin.open(file, O_RDONLY)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .dropFile)), id: id, descriptor: rejected)).code,
                       ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        XCTAssertEqual(fcntl(rejected, F_GETFD), -1); id += 1
        let badIndex = Darwin.open(file, O_RDONLY)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .dropFile, index: 1)), id: id, descriptor: badIndex)).code,
                       ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        XCTAssertEqual(fcntl(badIndex, F_GETFD), -1); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        _ = try send(lifecycle, .pause(reason: ControlV2Reason.user.rawValue), id: id); id += 1
        for _ in 0..<8 {
            XCTAssertEqual(try responses(try send(lifecycle, .attachResource(.init(role: .dropFile)), id: id,
                                                  descriptor: Darwin.open(file, O_RDONLY))),
                           [.ack(ControlV2Ack(ackedKind: 4, state: 3))])
            id += 1
        }
        try lifecycle.serviceFileDrops()
        XCTAssertFalse(lifecycle.hasDropWorker)
        _ = try send(lifecycle, .resume(reason: ControlV2Reason.user.rawValue), id: id); id += 1
        try lifecycle.serviceFileDrops()
        XCTAssertEqual(lifecycle.attachedDescriptorCount, 8)
        let extra = Darwin.open(file, O_RDONLY)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(.init(role: .dropFile)), id: id, descriptor: extra)).code,
                       ControlV2ErrorCode.resourceLimit.rawValue)
        XCTAssertEqual(fcntl(extra, F_GETFD), -1); id += 1
        let deadline = Date().addingTimeInterval(10)
        while lifecycle.hasDropWorker && Date() < deadline {
            usleep(1_000)
            try lifecycle.serviceFileDrops()
        }
        let offer = try XCTUnwrap(channel.frames().first { $0.type == AgentFrameType.fileOffer.rawValue })
        XCTAssertEqual(offer.payload.readLE(UInt64.self, at: 8), 1_048_576)
        // New HELLO invalidates remaining queued descriptors; a fresh attachment is admitted.
        channel.hello(); _ = try agent.service(); try lifecycle.serviceFileDrops()
        let fresh = Darwin.open(file, O_RDONLY)
        XCTAssertEqual(try responses(try send(lifecycle, .attachResource(.init(role: .dropFile)), id: id, descriptor: fresh)),
                       [.ack(ControlV2Ack(ackedKind: 4, state: 2))])
        lifecycle.closeAttachedDescriptors()
        XCTAssertEqual(fcntl(fresh, F_GETFD), -1)
    }

    func testLateDropWorkerResultIsDiscardedAfterAgentClose() throws {
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        let channel = DropTestChannel()
        var config = AgentService.Configuration()
        config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent,
                                  prepareDrop: { fd, request in
            entered.signal()
            release.wait()
            return try FileDropSource.prepare(adopting: fd, requestID: request)
        })
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-late-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 16))
        defer { try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        let fd = Darwin.open(file, O_RDONLY)
        _ = try send(lifecycle, .attachResource(.init(role: .dropFile)), id: id, descriptor: fd)
        try lifecycle.serviceFileDrops()
        XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
        try lifecycle.closeAgent()
        XCTAssertEqual(lifecycle.attachedDescriptorCount, 1)
        XCTAssertNotEqual(fcntl(fd, F_GETFD), -1)
        release.signal()
        let deadline = Date().addingTimeInterval(2)
        while lifecycle.hasDropWorker && Date() < deadline {
            usleep(1_000)
            try lifecycle.serviceFileDrops()
        }
        XCTAssertFalse(lifecycle.hasDropWorker)
        XCTAssertEqual(fcntl(fd, F_GETFD), -1)
        XCTAssertFalse(channel.frames().contains { $0.type == AgentFrameType.fileOffer.rawValue })
    }

    func testOptedDropsCancellationAndCredits() throws {
        let entered = DispatchSemaphore(value: 0), release = DispatchSemaphore(value: 0)
        let channel = DropTestChannel()
        var config = AgentService.Configuration(); config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent,
                                  prepareDrop: { fd, request in
            entered.signal(); release.wait()
            return try FileDropSource.prepare(adopting: fd, requestID: request)
        })
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-opted-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 32))
        defer { release.signal(); try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        var attach = ControlV2Attach(role: .dropFile); attach.fileStatusEvents = true
        let first = id
        for _ in 0..<8 {
            _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
        }
        try lifecycle.serviceFileDrops()
        XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY))).code,
                       ControlV2ErrorCode.resourceLimit.rawValue); id += 1
        _ = try send(lifecycle, .cancelFileTransfer(attachID: first), id: id); id += 1
        XCTAssertNil(lifecycle.takeDropStatus(fitting: 1)) // terminal retains its credit under backpressure
        XCTAssertEqual(try error(try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY))).code,
                       ControlV2ErrorCode.resourceLimit.rawValue); id += 1
        let bytes = try XCTUnwrap(lifecycle.takeDropStatus(fitting: 1024))
        var decoder = ControlV2Decoder(direction: .towardController); decoder.append(bytes)
        guard case .fileTransferStatus(let status) = try ControlV2Response.parse(try XCTUnwrap(decoder.nextFrame()).frame) else { return XCTFail() }
        XCTAssertEqual(status.attachID, first); XCTAssertEqual(status.status, 20)
        _ = try send(lifecycle, .cancelFileTransfer(attachID: first + 1), id: id); id += 1
        _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
        _ = try send(lifecycle, .cancelFileTransfer(attachID: first + 1), id: id); id += 1
        _ = try send(lifecycle, .pause(reason: ControlV2Reason.user.rawValue), id: id)
        release.signal()
        let deadline = Date().addingTimeInterval(2)
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        XCTAssertFalse(channel.frames().contains { $0.type == AgentFrameType.fileOffer.rawValue })
    }

    func testOptedPreparationFailureProducesTerminal() throws {
        struct Failure: Error {}
        let channel = DropTestChannel()
        var config = AgentService.Configuration(); config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent,
                                  prepareDrop: { fd, _ in Darwin.close(fd); throw Failure() })
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-failure-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 2))
        defer { try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        var attach = ControlV2Attach(role: .dropFile); attach.fileStatusEvents = true
        _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY))
        try lifecycle.serviceFileDrops()
        let deadline = Date().addingTimeInterval(2)
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        let bytes = try XCTUnwrap(lifecycle.takeDropStatus(fitting: 1024))
        var decoder = ControlV2Decoder(direction: .towardController); decoder.append(bytes)
        guard case .fileTransferStatus(let status) = try ControlV2Response.parse(try XCTUnwrap(decoder.nextFrame()).frame) else { return XCTFail() }
        XCTAssertEqual(status.attachID, id); XCTAssertEqual(status.status, 17)
        XCTAssertNil(lifecycle.takeDropStatus(fitting: 1024))
    }

    func testOutcomeRetainedBeforeNextDropAndAgentReset() throws {
        func le<T: FixedWidthInteger>(_ value: T) -> [UInt8] { withUnsafeBytes(of: value.littleEndian) { Array($0) } }
        let channel = DropTestChannel()
        var config = AgentService.Configuration(); config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent)
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-outcome-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data())
        defer { try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        var attach = ControlV2Attach(role: .dropFile); attach.fileStatusEvents = true
        let first = id
        for _ in 0..<2 {
            _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
        }
        try lifecycle.serviceFileDrops()
        let deadline = Date().addingTimeInterval(2)
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        let offer = try XCTUnwrap(channel.frames().first { $0.type == AgentFrameType.fileOffer.rawValue })
        let transfer = offer.payload.readLE(UInt64.self, at: 0)
        channel.incoming += AgentFrame(type: .fileOfferReply, seq: offer.seq,
            payload: le(transfer) + le(UInt16(4)) + le(UInt16(0)) + le(UInt32(0))).encoded()
        _ = try agent.service(); try lifecycle.serviceFileDrops()
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        XCTAssertTrue(channel.frames().contains { $0.type == AgentFrameType.fileOffer.rawValue })
        channel.hello(); _ = try agent.service(); try lifecycle.serviceFileDrops()
        var statuses: [ControlV2FileTransferStatus] = []
        while let bytes = lifecycle.takeDropStatus(fitting: 1024) {
            var decoder = ControlV2Decoder(direction: .towardController); decoder.append(bytes)
            if case .fileTransferStatus(let status) = try ControlV2Response.parse(try XCTUnwrap(decoder.nextFrame()).frame) {
                statuses.append(status)
            }
        }
        XCTAssertEqual(statuses.first { $0.attachID == first }?.status, 18)
        XCTAssertEqual(statuses.first { $0.attachID == first }?.guestStatus, 4)
        XCTAssertEqual(statuses.first { $0.attachID == first + 1 }?.status, 22)
    }

    func testCancelPreparedAndActiveDrops() throws {
        let entered = DispatchSemaphore(value: 0), release = DispatchSemaphore(value: 0)
        let channel = DropTestChannel()
        var config = AgentService.Configuration(); config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent,
                                  prepareDrop: { fd, request in
            entered.signal(); release.wait()
            return try FileDropSource.prepare(adopting: fd, requestID: request)
        })
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-cancel-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 16))
        defer { release.signal(); try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        var attach = ControlV2Attach(role: .dropFile); attach.fileStatusEvents = true
        let first = id
        _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
        try lifecycle.serviceFileDrops(); XCTAssertEqual(entered.wait(timeout: .now() + 2), .success)
        _ = try send(lifecycle, .pause(reason: ControlV2Reason.user.rawValue), id: id); id += 1
        release.signal()
        let deadline = Date().addingTimeInterval(2)
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        _ = try send(lifecycle, .cancelFileTransfer(attachID: first), id: id); id += 1
        _ = try send(lifecycle, .resume(reason: ControlV2Reason.user.rawValue), id: id); id += 1
        let second = id
        _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
        try lifecycle.serviceFileDrops(); XCTAssertEqual(entered.wait(timeout: .now() + 2), .success); release.signal()
        while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
        XCTAssertTrue(channel.frames().contains { $0.type == AgentFrameType.fileOffer.rawValue })
        _ = try send(lifecycle, .cancelFileTransfer(attachID: second), id: id)
        XCTAssertTrue(channel.frames().contains { $0.type == AgentFrameType.fileCancel.rawValue })
        var statuses: [ControlV2FileTransferStatus] = []
        while let bytes = lifecycle.takeDropStatus(fitting: 1024) {
            var decoder = ControlV2Decoder(direction: .towardController); decoder.append(bytes)
            if case .fileTransferStatus(let status) = try ControlV2Response.parse(try XCTUnwrap(decoder.nextFrame()).frame) {
                statuses.append(status)
            }
        }
        XCTAssertEqual(statuses.first { $0.attachID == first }?.status, 20)
        XCTAssertEqual(statuses.first { $0.attachID == first }?.total, 16)
        XCTAssertEqual(statuses.first { $0.attachID == second }?.status, 20)
    }

    func testGuestChunkFailureAndGuestCancellationStatus() throws {
        func le<T: FixedWidthInteger>(_ value: T) -> [UInt8] { withUnsafeBytes(of: value.littleEndian) { Array($0) } }
        let channel = DropTestChannel()
        var config = AgentService.Configuration(); config.allowedBits |= AgentCapability.fileDrop
        let agent = AgentService(channel: channel, configuration: config)
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent)
        var id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id); id += 1
        channel.hello(); _ = try agent.service(); _ = channel.frames()
        let file = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-guest-failure-\(getpid()).bin")
        FileManager.default.createFile(atPath: file, contents: Data(count: 1))
        defer { try? FileManager.default.removeItem(atPath: file); lifecycle.closeAttachedDescriptors() }
        var attach = ControlV2Attach(role: .dropFile); attach.fileStatusEvents = true
        func begin() throws -> (UInt32, AgentFrame) {
            let attachID = id
            _ = try send(lifecycle, .attachResource(attach), id: id, descriptor: Darwin.open(file, O_RDONLY)); id += 1
            try lifecycle.serviceFileDrops()
            let deadline = Date().addingTimeInterval(2)
            while lifecycle.hasDropWorker && Date() < deadline { usleep(1_000); try lifecycle.serviceFileDrops() }
            return (attachID, try XCTUnwrap(channel.frames().first { $0.type == AgentFrameType.fileOffer.rawValue }))
        }
        func status() throws -> ControlV2FileTransferStatus {
            let bytes = try XCTUnwrap(lifecycle.takeDropStatus(fitting: 1024))
            var decoder = ControlV2Decoder(direction: .towardController); decoder.append(bytes)
            guard case .fileTransferStatus(let value) = try ControlV2Response.parse(try XCTUnwrap(decoder.nextFrame()).frame) else {
                throw ControlV2FatalError.structure("expected status")
            }
            return value
        }
        let (first, offer) = try begin()
        let transfer = offer.payload.readLE(UInt64.self, at: 0)
        channel.incoming += AgentFrame(type: .fileOfferReply, seq: offer.seq,
            payload: le(transfer) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(4096))).encoded()
        _ = try agent.service(); try lifecycle.serviceFileDrops()
        let chunk = try XCTUnwrap(channel.frames().first { $0.type == AgentFrameType.fileChunk.rawValue })
        channel.incoming += AgentFrame(type: .fileChunkAck, seq: chunk.seq,
            payload: le(transfer) + le(UInt64(0)) + le(UInt16(2)) + [UInt8](repeating: 0, count: 6)).encoded()
        _ = try agent.service(); try lifecycle.serviceFileDrops()
        let failed = try status()
        XCTAssertEqual(failed.attachID, first); XCTAssertEqual(failed.status, 19); XCTAssertEqual(failed.guestStatus, 2)
        _ = channel.frames()
        let (second, offer2) = try begin()
        let transfer2 = offer2.payload.readLE(UInt64.self, at: 0)
        channel.incoming += AgentFrame(type: .fileCancel, seq: 99,
            payload: le(transfer2) + le(UInt16(1)) + [UInt8](repeating: 0, count: 6)).encoded()
        _ = try agent.service(); try lifecycle.serviceFileDrops()
        let cancelled = try status()
        XCTAssertEqual(cancelled.attachID, second); XCTAssertEqual(cancelled.status, 20)
    }

    // MARK: PREPARE_DISK (S11-08)

    func testStorageStatusMapping() {
        func code(_ status: UInt32, errno: Int32 = 0) -> (ControlV2ErrorCode, UInt64, UInt64)? {
            DiskImageStorage.map(status: status, osErrno: errno, required: 7, available: 3).map { ($0.code, $0.aux0, $0.aux1) }
        }
        XCTAssertNil(DiskImageStorage.map(status: 0, osErrno: 0, required: 0, available: 0))
        XCTAssertTrue(code(1)! == (.invalidArgument, 8, 0))
        XCTAssertTrue(code(1, errno: EBADF)! == (.ioError, UInt64(EBADF), 0))
        XCTAssertTrue(code(2)! == (.invalidName, 0, 0))
        XCTAssertTrue(code(3)! == (.diskExists, 0, 0))
        XCTAssertTrue(code(6)! == (.insufficientSpace, 7, 3))
        XCTAssertTrue(code(11, errno: EIO)! == (.ioError, UInt64(EIO), 0))
        // Statuses of `inspect` and numbers outside the closed list are not answers of `create`.
        for status: UInt32 in [4, 5, 7, 8, 9, 10, 12, 99] { XCTAssertEqual(code(status, errno: 5)?.0, .ioError, "status \(status)") }
    }

    func testPrepareDiskCreatesTheImageInsideDisks() throws {
        let bundle = (NSTemporaryDirectory() as NSString).appendingPathComponent("lifecycle-prepare-\(getpid()).odvm")
        try FileManager.default.createDirectory(atPath: bundle + "/disks", withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(atPath: bundle) }
        let lifecycle = Lifecycle(runner: FakeRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, bundlePath: bundle)
        _ = try send(lifecycle, .hello, id: 0)
        let output = try send(lifecycle, .prepareDisk(ControlV2PrepareDisk(capacityBytes: 1 << 20, name: Array("disk0.img".utf8))), id: 1)
        XCTAssertEqual(try responses(output), [.progress(requestKind: 5, completed: 1 << 20, total: 1 << 20),
                                               .ack(ControlV2Ack(ackedKind: 5, state: 1))])
        var info = stat()
        XCTAssertEqual(stat(bundle + "/disks/disk0.img", &info), 0)
        XCTAssertEqual(info.st_size, 1 << 20)
        // The same name again: disk_exists, no second image, no PROGRESS.
        let again = try send(lifecycle, .prepareDisk(ControlV2PrepareDisk(capacityBytes: 4096, name: Array("disk0.img".utf8))), id: 2)
        XCTAssertEqual(try error(again).code, ControlV2ErrorCode.diskExists.rawValue)
        XCTAssertEqual(stat(bundle + "/disks/disk0.img", &info), 0)
        XCTAssertEqual(info.st_size, 1 << 20)
        // A capacity that is not a multiple of 512 is refused by the ABI.
        let odd = try send(lifecycle, .prepareDisk(ControlV2PrepareDisk(capacityBytes: 1000, name: Array("odd.img".utf8))), id: 3)
        let report = try error(odd)
        XCTAssertEqual(report.code, ControlV2ErrorCode.invalidArgument.rawValue)
        XCTAssertEqual(report.aux0, 8)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: bundle + "/disks"), ["disk0.img"])
    }

    // MARK: SHUTDOWN through the guest agent (S11-22)

    private func makeWithAgent(canShutdown: Bool = true) -> (Lifecycle, FakeRunner, FakeAgent) {
        let runner = FakeRunner()
        let agent = FakeAgent()
        agent.canShutdown = canShutdown
        return (Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent), runner, agent)
    }

    private func running(_ lifecycle: Lifecycle) throws -> UInt32 {
        let id = try ready(lifecycle)
        _ = try send(lifecycle, .start(operationID: 0), id: id)
        return id + 1
    }

    func testShutdownGoesInFlightAndDoneStopsTheMachine() throws {
        let (lifecycle, runner, agent) = makeWithAgent()
        let id = try running(lifecycle)
        XCTAssertEqual(agent.calls, ["started"])
        // running -> shutting_down (reason user) and no terminal frame yet.
        XCTAssertEqual(try responses(try send(lifecycle, .shutdown(operationID: 0), id: id)), [.stateChanged(from: 2, to: 4, reason: 1)])
        XCTAssertEqual(agent.calls, ["started", "beginShutdown"])
        XCTAssertEqual(lifecycle.state, .shuttingDown)
        // The same ID again: `ACK in_progress` (not terminal); the same ID with another kind: conflict.
        XCTAssertEqual(try responses(try send(lifecycle, .shutdown(operationID: 0), id: id)),
                       [.ack(ControlV2Ack(code: ControlV2Ack.codeInProgress, ackedKind: 10, state: 4))])
        XCTAssertEqual(try error(try send(lifecycle, .query, id: id)).code, ControlV2ErrorCode.requestIDConflict.rawValue)
        // QUERY is answered; any other new request is `operation_in_progress`, the in-flight request is untouched.
        XCTAssertEqual(try responses(try send(lifecycle, .query, id: id + 1)), [.state(ControlV2StateReport(state: 4, flags: 1, lastReason: 1))])
        XCTAssertEqual(try error(try send(lifecycle, .pause(reason: 1), id: id + 2)).code, ControlV2ErrorCode.operationInProgress.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .setClipboard(ControlV2Clipboard(generation: 1, text: [])), id: id + 3)).code,
                       ControlV2ErrorCode.operationInProgress.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .shutdown(operationID: 0), id: id + 4)).code, ControlV2ErrorCode.operationInProgress.rawValue)
        // A replay of a request refused in flight is its stored answer.
        XCTAssertTrue(try error(try send(lifecycle, .pause(reason: 1), id: id + 2)).replayed)
        let done = lifecycle.agentShutdownFinished(.done)
        XCTAssertEqual(try responses(done), [
            .stateChanged(from: 4, to: 1, reason: 4), .ack(ControlV2Ack(ackedKind: 10, state: 1)),
        ])
        XCTAssertEqual(done.frames.map(\.requestID), [id, id])
        XCTAssertEqual(done.exitStatus, VMHostExitStatus.ok)
        XCTAssertEqual(runner.calls, ["start(1,1)", "stop"])
        // After the answer the ID is a completed request.
        XCTAssertTrue(try responses(try send(lifecycle, .shutdown(operationID: 0), id: id)).contains { if case .ack(let ack) = $0 { return ack.replayed }; return false })
    }

    func testSetClipboardRequiresOptInAndLiveAgent() throws {
        let disabled = make().0
        var id = try running(disabled)
        let text = ControlV2Clipboard(generation: 1, text: Array("text".utf8))
        var report = try error(try send(disabled, .setClipboard(text), id: id))
        XCTAssertEqual(report.code, ControlV2ErrorCode.unsupported.rawValue)

        // The test injection permits this profile/configuration, but SET still refuses without a live agent service.
        let runner = FakeRunner()
        let injected = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30,
                                 hasDetachedAgentInjection: true)
        id = try ready(injected, configuration: ControlV2Configure(machineProfile: 1, clipboardSync: 1))
        _ = try send(injected, .start(operationID: 0), id: id)
        report = try error(try send(injected, .setClipboard(text), id: id + 1))
        XCTAssertEqual(report.code, ControlV2ErrorCode.unsupportedNoAgent.rawValue)
    }

    func testSetClipboardRejectsMalformedValuesWithFieldOffsets() throws {
        let lifecycle = make().0
        let id = try running(lifecycle)
        let invalid: [(ControlV2Clipboard, UInt64)] = [
            (ControlV2Clipboard(generation: 0, text: []), 0),
            (ControlV2Clipboard(generation: 1, text: [0xC3, 0x28]), 8),
            (ControlV2Clipboard(generation: 1, text: [0]), 8),
            (ControlV2Clipboard(generation: 1, text: [UInt8](repeating: 0x41, count: 60_001)), 4),
        ]
        for (offset, entry) in invalid.enumerated() {
            let report = try error(try send(lifecycle, .setClipboard(entry.0), id: id + UInt32(offset)))
            XCTAssertEqual(report.code, ControlV2ErrorCode.invalidArgument.rawValue)
            XCTAssertEqual(report.aux0, entry.1)
        }
    }

    func testShutdownTimeoutAndRefusalReturnToRunning() throws {
        let (lifecycle, runner, agent) = makeWithAgent()
        var id = try running(lifecycle)
        _ = try send(lifecycle, .shutdown(operationID: 0), id: id)
        let timedOut = lifecycle.agentShutdownFinished(.timedOut)
        let frames = try responses(timedOut)
        XCTAssertEqual(frames.first, .stateChanged(from: 4, to: 2, reason: 4))
        guard case .error(let report) = frames.last else { return XCTFail("ERROR expected") }
        XCTAssertEqual(report.code, ControlV2ErrorCode.shutdownTimeout.rawValue)
        XCTAssertEqual(report.state, 2)
        XCTAssertFalse(report.fatal)
        XCTAssertNil(timedOut.exitStatus)
        XCTAssertEqual(lifecycle.state, .running)
        id += 1
        _ = try send(lifecycle, .shutdown(operationID: 0), id: id)
        let refused = try responses(lifecycle.agentShutdownFinished(.refused(ackStatus: 1, osError: 1314)))
        guard case .error(let refusal) = refused.last else { return XCTFail("ERROR expected") }
        XCTAssertEqual(refusal.code, ControlV2ErrorCode.shutdownRefused.rawValue)
        XCTAssertEqual([refusal.aux0, refusal.aux1], [1, 1314])
        XCTAssertEqual(lifecycle.state, .running)
        // An outcome with nothing in flight changes nothing.
        XCTAssertEqual(lifecycle.agentShutdownFinished(.done).frames, [])
        XCTAssertEqual(runner.calls, ["start(1,1)"])
        XCTAssertEqual(agent.calls, ["started", "beginShutdown", "beginShutdown"])
    }

    func testStopInterruptsShutdownInFlight() throws {
        let (lifecycle, _, agent) = makeWithAgent()
        let id = try running(lifecycle)
        _ = try send(lifecycle, .shutdown(operationID: 0), id: id)
        let stop = try send(lifecycle, .stop(operationID: 0), id: id + 1)
        // STATE_CHANGED -> stopped (user), ACK of STOP; the SHUTDOWN gets no terminal answer.
        XCTAssertEqual(try responses(stop), [.stateChanged(from: 4, to: 1, reason: 1), .ack(ControlV2Ack(ackedKind: 9, state: 1))])
        XCTAssertEqual(stop.exitStatus, VMHostExitStatus.ok)
        XCTAssertEqual(agent.calls, ["started", "beginShutdown", "cancelShutdown"])
        XCTAssertEqual(lifecycle.agentShutdownFinished(.done).frames, [])
    }

    func testShutdownWithoutTheCapabilityAndWithAnOperationID() throws {
        // The disk rule of section 7.2 step 7 is not reachable here: a machine with a disk cannot START (section 7.3).
        // An agent without the SHUTDOWN capability is no agent for SHUTDOWN.
        let (lifecycle, _, agent) = makeWithAgent(canShutdown: false)
        let id = try running(lifecycle)
        XCTAssertEqual(try error(try send(lifecycle, .shutdown(operationID: 0), id: id)).code, ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        XCTAssertEqual(try error(try send(lifecycle, .shutdown(operationID: 7), id: id + 1)).code, ControlV2ErrorCode.unsupportedDurability.rawValue)
        XCTAssertEqual(agent.calls, ["started"])
        XCTAssertEqual(lifecycle.state, .running)
    }

    func testPauseAndResumeReachTheAgent() throws {
        let (lifecycle, _, agent) = makeWithAgent()
        let id = try running(lifecycle)
        _ = try send(lifecycle, .pause(reason: 1), id: id)
        _ = try send(lifecycle, .resume(reason: 1), id: id + 1)
        XCTAssertEqual(agent.calls, ["started", "paused", "resumed"])
        // EOF while shutting down is a lost transport (status 5), not a clean shutdown.
        _ = try send(lifecycle, .shutdown(operationID: 0), id: id + 2)
        XCTAssertEqual(lifecycle.statusOnEndOfStream(), VMHostExitStatus.transportLost)
    }
}
