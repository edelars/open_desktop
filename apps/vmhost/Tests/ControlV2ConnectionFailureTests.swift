import Darwin
import XCTest
import ODShared
import ODHostABI
@testable import od_vmhost

final class ControlV2ConnectionFailureXCTests: XCTestCase {
    func testControlDisplayAndInputFDsRejectNonSocketEndpointsWithoutMutation() throws {
        let filePath = FileManager.default.temporaryDirectory.appendingPathComponent("control-v2-fd-\(UUID().uuidString)")
        XCTAssertTrue(FileManager.default.createFile(atPath: filePath.path, contents: Data()))
        let fileFD = open(filePath.path, O_RDONLY)
        XCTAssertGreaterThanOrEqual(fileFD, 0)
        defer { Darwin.close(fileFD); try? FileManager.default.removeItem(at: filePath) }

        var pipeFDs: [Int32] = [-1, -1]
        XCTAssertEqual(Darwin.pipe(&pipeFDs), 0)
        defer { Darwin.close(pipeFDs[0]); Darwin.close(pipeFDs[1]) }

        let datagramFD = Darwin.socket(AF_UNIX, SOCK_DGRAM, 0)
        XCTAssertGreaterThanOrEqual(datagramFD, 0)
        defer { Darwin.close(datagramFD) }

        let unconnectedStreamFD = Darwin.socket(AF_UNIX, SOCK_STREAM, 0)
        XCTAssertGreaterThanOrEqual(unconnectedStreamFD, 0)
        defer { Darwin.close(unconnectedStreamFD) }

        let internet = try internetSocketPair()
        defer { Darwin.close(internet.0); Darwin.close(internet.1) }

        for role in ["control", "display", "input"] {
            for invalidFD in [fileFD, pipeFDs[0], datagramFD, unconnectedStreamFD, internet.0] {
                let control = try socketPair()
                defer { Darwin.close(control.0); Darwin.close(control.1) }
                var args = ["--control-v2", "--socket-fd", String(role == "control" ? invalidFD : control.0),
                            "--bundle", FileManager.default.temporaryDirectory.path]
                if role == "display" { args += ["--display-fd", String(invalidFD)] }
                if role == "input" { args += ["--input-fd", String(invalidFD)] }
                let statusFlags = fcntl(invalidFD, F_GETFL)
                let descriptorFlags = fcntl(invalidFD, F_GETFD)
                XCTAssertGreaterThanOrEqual(statusFlags, 0)
                XCTAssertGreaterThanOrEqual(descriptorFlags, 0)
                XCTAssertThrowsError(try ControlV2Options.parse(args)) { XCTAssertTrue($0 is ControlV2UsageError) }
                XCTAssertEqual(fcntl(invalidFD, F_GETFL), statusFlags, "\(role) validation mutated status flags")
                XCTAssertEqual(fcntl(invalidFD, F_GETFD), descriptorFlags, "\(role) validation mutated descriptor flags")
            }

            let control = try socketPair()
            defer { Darwin.close(control.0); Darwin.close(control.1) }
            let closedFD = Int32.max
            var args = ["--control-v2", "--socket-fd", String(role == "control" ? closedFD : control.0),
                        "--bundle", FileManager.default.temporaryDirectory.path]
            if role == "display" { args += ["--display-fd", String(closedFD)] }
            if role == "input" { args += ["--input-fd", String(closedFD)] }
            XCTAssertThrowsError(try ControlV2Options.parse(args)) { XCTAssertTrue($0 is ControlV2UsageError) }
        }

        let endpoints = [try socketPair(), try socketPair(), try socketPair()]
        defer { endpoints.forEach { Darwin.close($0.0); Darwin.close($0.1) } }
        let validArgs = ["--control-v2", "--socket-fd", String(endpoints[0].0), "--bundle",
                         FileManager.default.temporaryDirectory.path, "--display-fd", String(endpoints[1].0),
                         "--input-fd", String(endpoints[2].0)]
        XCTAssertNotNil(try ControlV2Options.parse(validArgs), "all three connected AF_UNIX stream endpoints are valid")
    }

    func testAgentTestFDValidationRequiresStreamSocket() throws {
        let control = try socketPair()
        defer { Darwin.close(control.0); Darwin.close(control.1) }
        let path = FileManager.default.temporaryDirectory.path
        let args: (Int32) -> [String] = { fd in
            ["--control-v2", "--socket-fd", String(control.0), "--bundle", path, "--agent-test-inject", String(fd)]
        }

        let stream = try socketPair()
        defer { Darwin.close(stream.0); Darwin.close(stream.1) }
        XCTAssertNotNil(try ControlV2Options.parse(args(stream.0)))

        let datagram = Darwin.socket(AF_UNIX, SOCK_DGRAM, 0)
        XCTAssertGreaterThanOrEqual(datagram, 0)
        defer { Darwin.close(datagram) }
        XCTAssertThrowsError(try ControlV2Options.parse(args(datagram))) { XCTAssertTrue($0 is ControlV2UsageError) }

        var pipeFDs: [Int32] = [-1, -1]
        XCTAssertEqual(Darwin.pipe(&pipeFDs), 0)
        defer { Darwin.close(pipeFDs[0]); Darwin.close(pipeFDs[1]) }
        XCTAssertThrowsError(try ControlV2Options.parse(args(pipeFDs[0]))) { XCTAssertTrue($0 is ControlV2UsageError) }

        let filePath = FileManager.default.temporaryDirectory.appendingPathComponent("agent-fd-\(UUID().uuidString)")
        XCTAssertTrue(FileManager.default.createFile(atPath: filePath.path, contents: Data()))
        let fileFD = open(filePath.path, O_RDONLY)
        XCTAssertGreaterThanOrEqual(fileFD, 0)
        defer { Darwin.close(fileFD); try? FileManager.default.removeItem(at: filePath) }
        XCTAssertThrowsError(try ControlV2Options.parse(args(fileFD))) { XCTAssertTrue($0 is ControlV2UsageError) }

        XCTAssertThrowsError(try ControlV2Options.parse(args(Int32.max))) { XCTAssertTrue($0 is ControlV2UsageError) }
    }

    func testFirmwareOwnerFixtureOptionRequiresDisplayAndV2Input() throws {
        let control = try socketPair()
        let display = try socketPair()
        let input = try socketPair()
        defer {
            for fd in [control.0, control.1, display.0, display.1, input.0, input.1] { Darwin.close(fd) }
        }
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let image = root.appendingPathComponent("tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img").path
        let base = ["--control-v2", "--socket-fd", String(control.0), "--bundle", FileManager.default.temporaryDirectory.path,
                    "--display-fd", String(display.0), "--input-fd", String(input.0), "--input-version", "2",
                    "--firmware-owner-test-image", image]
        XCTAssertNotNil(try ControlV2Options.parse(base))
        var noDisplay = base
        let displayOption = try XCTUnwrap(noDisplay.firstIndex(of: "--display-fd"))
        noDisplay.removeSubrange(displayOption..<(displayOption + 2))
        XCTAssertThrowsError(try ControlV2Options.parse(noDisplay)) { XCTAssertTrue($0 is ControlV2UsageError) }
        var v1 = base
        let versionOption = try XCTUnwrap(v1.firstIndex(of: "--input-version"))
        v1[versionOption + 1] = "1"
        XCTAssertThrowsError(try ControlV2Options.parse(v1)) { XCTAssertTrue($0 is ControlV2UsageError) }
    }

    func testStage11AgentProbeFixtureIsExplicitAndCannotUseDetachedInjection() throws {
        let control = try socketPair()
        let agent = try socketPair()
        defer { for fd in [control.0, control.1, agent.0, agent.1] { Darwin.close(fd) } }
        let base = ["--control-v2", "--socket-fd", String(control.0), "--bundle",
                    FileManager.default.temporaryDirectory.path, "--stage11-agent-probe-test"]
        let options = try XCTUnwrap(ControlV2Options.parse(base))
        XCTAssertTrue(options.stage11AgentProbeTest)
        XCTAssertNil(options.displayFD)
        XCTAssertNil(options.inputFD)
        var detached = base
        detached += ["--agent-test-inject", String(agent.0)]
        XCTAssertThrowsError(try ControlV2Options.parse(detached)) { error in
            XCTAssertTrue(error is ControlV2UsageError)
            XCTAssertTrue(String(describing: error).contains("cannot be combined"))
        }
    }

    func testRuntimeAgentReadABIErrorEmitsFailedThenFatalErrorAndStatus6() throws {
        try assertRuntimeAgentABIFailure(.read)
    }

    func testRuntimeAgentWriteABIErrorEmitsFailedThenFatalErrorAndStatus6() throws {
        try assertRuntimeAgentABIFailure(.write)
    }

    func testStartupAgentOSFailureEmitsFatalIOErrorBeforeReadyAndStatus3() throws {
        try assertStartupAgentFailure(.io(errno: EIO), expectedStatus: VMHostExitStatus.lockRejected, expectedCode: .ioError,
                                      expectedErrno: EIO)
    }

    func testStartupAgentABIFailuresEmitFailedThenFatalErrorBeforeReadyAndStatus6() throws {
        try assertStartupAgentFailure(.abi(status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue)),
                                      expectedStatus: VMHostExitStatus.failed, expectedCode: .hostFailure)
        try assertStartupAgentFailure(.abi(status: 0xFFFF), expectedStatus: VMHostExitStatus.failed,
                                      expectedCode: .hostFailure)
        try assertStartupAgentFailure(.okNull, expectedStatus: VMHostExitStatus.failed, expectedCode: .hostFailure)
    }

    func testMalformedInitialControlFrameDoesNotCreateAgentChannel() throws {
        let control = try socketPair()
        let agentSocket = try socketPair()
        defer { Darwin.close(control.1); Darwin.close(agentSocket.1) }
        var controlHostFD = control.0
        defer { if controlHostFD >= 0 { Darwin.close(controlHostFD) } }

        let runner = try DisplayProfileRunner(displayFD: nil)
        defer { runner.teardown() }
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30)
        var factoryCalls = 0
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil, agent: nil,
                                             agentChannel: nil, startupAgentFactory: { fd in
            factoryCalls += 1
            return try TestAgentChannel(fd: fd)
        }, startupAgentFD: agentSocket.0)
        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .configure(ControlV2Configure()), requestID: 1), to: control.1)
        XCTAssertEqual(connection.run(), VMHostExitStatus.protocolError)
        XCTAssertEqual(factoryCalls, 0)
        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000))
    }

    func testBundleLockFailurePrecedesAgentChannelCreation() throws {
        let control = try socketPair()
        let agentSocket = try socketPair()
        defer { Darwin.close(control.1); Darwin.close(agentSocket.1) }
        var controlHostFD = control.0
        defer { if controlHostFD >= 0 { Darwin.close(controlHostFD) } }

        let runner = try DisplayProfileRunner(displayFD: nil)
        defer { runner.teardown() }
        let lifecycle = Lifecycle(runner: runner, lockFailure: .busy, hostMemoryBytes: 64 << 30)
        var factoryCalls = 0
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil, agent: nil,
                                             agentChannel: nil, startupAgentFactory: { fd in
            factoryCalls += 1
            return try TestAgentChannel(fd: fd)
        }, startupAgentFD: agentSocket.0)
        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .hello, requestID: 0), to: control.1)

        XCTAssertEqual(connection.run(), VMHostExitStatus.lockRejected)
        XCTAssertEqual(factoryCalls, 0)
        guard case .error(let report) = try responses(1, from: reader).first else {
            return XCTFail("bundle lock error must take precedence")
        }
        XCTAssertEqual(report.code, ControlV2ErrorCode.busy.rawValue)
        XCTAssertEqual(report.state, 1)
        XCTAssertTrue(report.fatal)
        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000))
        XCTAssertLessThan(fcntl(agentSocket.0, F_GETFD), 0, "the untransferred startup descriptor closes once")
    }

    func testRunReturnsOnControlEOFWithoutInjectedAgentFailure() throws {
        let control = try socketPair()
        let agentSocket = try socketPair()
        defer { Darwin.close(control.1); Darwin.close(agentSocket.1) }
        var controlHostFD = control.0
        var agentHostFD = agentSocket.0
        var channel: TestAgentChannel?
        var runner: DisplayProfileRunner?
        defer {
            channel?.close()
            runner?.teardown()
            if agentHostFD >= 0 { Darwin.close(agentHostFD) }
            if controlHostFD >= 0 { Darwin.close(controlHostFD) }
        }

        let oldFlags = fcntl(controlHostFD, F_GETFL)
        XCTAssertGreaterThanOrEqual(oldFlags, 0)
        XCTAssertEqual(fcntl(controlHostFD, F_SETFL, oldFlags | O_NONBLOCK), 0)
        var noSIGPIPE: Int32 = 1
        XCTAssertEqual(setsockopt(controlHostFD, SOL_SOCKET, SO_NOSIGPIPE, &noSIGPIPE,
                                  socklen_t(MemoryLayout<Int32>.size)), 0)

        channel = try TestAgentChannel(fd: agentHostFD)
        agentHostFD = -1 // TestAgentChannel owns this descriptor now.
        runner = try DisplayProfileRunner(displayFD: nil)
        guard let channel, let runner else { return XCTFail("test channel and runner must initialize") }
        let agent = AgentService(channel: channel)
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent)
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil,
                                             agent: agent, agentChannel: channel)
        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .hello, requestID: 0), to: control.1)
        send(ControlV2Frame(request: .configure(ControlV2Configure()), requestID: 1), to: control.1)
        send(ControlV2Frame(request: .start(operationID: 0), requestID: 2), to: control.1)
        XCTAssertEqual(shutdown(control.1, SHUT_WR), 0)

        XCTAssertEqual(connection.run(), VMHostExitStatus.transportLost)
        XCTAssertEqual(try responses(1, from: reader), [.ready(profile: 2)])
        XCTAssertEqual(try responses(1, from: reader),
                       [.ack(ControlV2Ack(ackedKind: ControlV2Kind.configure.rawValue, state: 1))])
        XCTAssertEqual(try responses(2, from: reader), [
            .stateChanged(from: 1, to: 2, reason: 1),
            .ack(ControlV2Ack(ackedKind: ControlV2Kind.start.rawValue, state: 2)),
        ])
        // A live session publishes its initial agent snapshot, even before a guest HELLO (§6.10).
        XCTAssertEqual(try responses(1, from: reader), [.agentCapabilities(0)])
        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000),
                     "EOF without an injected failure must terminate the real connection")
        channel.close()
        XCTAssertFalse(channel.guestSideOpen)
        runner.teardown()
        XCTAssertFalse(runner.isPolling)
    }

    func testControlV2Profile8UsesSessionCOM2AndKeepsShutdownUnsupportedWithoutGuestHello() throws {
        let control = try socketPair()
        defer { Darwin.close(control.1) }
        var controlHostFD = control.0
        defer { if controlHostFD >= 0 { Darwin.close(controlHostFD) } }

        let runner = try DisplayProfileRunner(displayFD: nil)
        defer { runner.teardown() }
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30)
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil,
                                             agent: nil, agentChannel: nil)
        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .hello, requestID: 0), to: control.1)
        send(ControlV2Frame(request: .configure(ControlV2Configure(machineProfile: 8, displayScreens: 1)), requestID: 1),
             to: control.1)
        send(ControlV2Frame(request: .start(operationID: 0), requestID: 2), to: control.1)
        send(ControlV2Frame(request: .query, requestID: 3), to: control.1)
        send(ControlV2Frame(request: .shutdown(operationID: 0), requestID: 4), to: control.1)
        send(ControlV2Frame(request: .stop(operationID: 0), requestID: 5), to: control.1)
        XCTAssertEqual(shutdown(control.1, SHUT_WR), 0)

        XCTAssertEqual(connection.run(), VMHostExitStatus.ok)
        XCTAssertEqual(try responses(1, from: reader), [.ready(profile: 2)])
        XCTAssertEqual(try responses(1, from: reader),
                       [.ack(ControlV2Ack(ackedKind: ControlV2Kind.configure.rawValue, state: 1))])
        XCTAssertEqual(try responses(2, from: reader), [
            .stateChanged(from: 1, to: 2, reason: 1),
            .ack(ControlV2Ack(ackedKind: ControlV2Kind.start.rawValue, state: 2)),
        ])
        XCTAssertEqual(try responses(1, from: reader), [.state(ControlV2StateReport(state: 2, flags: ControlV2StateReport.flagConfigured, lastReason: 1))])
        guard case .error(let noAgent) = try responses(1, from: reader).first else {
            return XCTFail("a display test probe without guest HELLO must not claim an agent")
        }
        XCTAssertEqual(noAgent.code, ControlV2ErrorCode.unsupportedNoAgent.rawValue)
        XCTAssertEqual(try responses(2, from: reader), [
            .stateChanged(from: 2, to: 1, reason: 1),
            .ack(ControlV2Ack(ackedKind: ControlV2Kind.stop.rawValue, state: 1)),
        ])
        XCTAssertFalse(runner.isPolling)
        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000))
    }

    private func assertRuntimeAgentABIFailure(_ operation: AgentChannelABIOperation) throws {
        let control = try socketPair()
        let agentSocket = try socketPair()
        defer { Darwin.close(control.1); Darwin.close(agentSocket.1) }
        var controlHostFD = control.0
        var agentHostFD = agentSocket.0
        var channel: TestAgentChannel?
        var runner: DisplayProfileRunner?
        defer {
            channel?.close()
            runner?.teardown()
            if agentHostFD >= 0 { Darwin.close(agentHostFD) }
            if controlHostFD >= 0 { Darwin.close(controlHostFD) }
        }

        let oldFlags = fcntl(controlHostFD, F_GETFL)
        XCTAssertGreaterThanOrEqual(oldFlags, 0)
        XCTAssertEqual(fcntl(controlHostFD, F_SETFL, oldFlags | O_NONBLOCK), 0)
        var noSIGPIPE: Int32 = 1
        XCTAssertEqual(setsockopt(controlHostFD, SOL_SOCKET, SO_NOSIGPIPE, &noSIGPIPE,
                                  socklen_t(MemoryLayout<Int32>.size)), 0)

        channel = try TestAgentChannel(fd: agentHostFD)
        agentHostFD = -1 // TestAgentChannel owns this descriptor now.
        runner = try DisplayProfileRunner(displayFD: nil)
        guard let channel, let runner else { return XCTFail("test channel and runner must initialize") }
        let agent = AgentService(channel: channel)
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30, agent: agent)
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil,
                                             agent: agent, agentChannel: channel)

        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .hello, requestID: 0), to: control.1)
        send(ControlV2Frame(request: .configure(ControlV2Configure()), requestID: 1), to: control.1)
        send(ControlV2Frame(request: .start(operationID: 0), requestID: 2), to: control.1)
        channel.injectABIFailureForTesting(operation, status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
        if operation == .write {
            let hello = AgentFrame(type: .hello, seq: 1, payload: helloPayload()).encoded()
            send(hello, to: agentSocket.1)
        }
        XCTAssertEqual(shutdown(control.1, SHUT_WR), 0)

        let status = connection.run()
        XCTAssertEqual(status, VMHostExitStatus.failed)

        XCTAssertEqual(try responses(1, from: reader), [.ready(profile: 2)])
        XCTAssertEqual(try responses(1, from: reader),
                       [.ack(ControlV2Ack(ackedKind: ControlV2Kind.configure.rawValue, state: 1))])
        XCTAssertEqual(try responses(2, from: reader), [
            .stateChanged(from: 1, to: 2, reason: 1),
            .ack(ControlV2Ack(ackedKind: ControlV2Kind.start.rawValue, state: 2)),
        ])
        let failure = try responses(2, from: reader)
        XCTAssertEqual(failure.count, 2)
        XCTAssertEqual(failure[0], .stateChanged(from: 2, to: 5, reason: 5))
        guard case .error(let report) = failure[1] else { return XCTFail("fatal host_failure expected") }
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostFailure.rawValue)
        XCTAssertEqual(report.failedKind, 0)
        XCTAssertEqual(report.state, 5)
        XCTAssertTrue(report.fatal)
        let detail = String(decoding: report.detail, as: UTF8.self)
        XCTAssertTrue(detail.contains(operation == .read ? "od_agent_channel_read_v1" : "od_agent_channel_write_v1"))

        channel.close()
        XCTAssertFalse(channel.guestSideOpen)
        runner.teardown()
        XCTAssertFalse(runner.isPolling)
        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000),
                     "no frame may follow the fatal ERROR")
    }

    private func assertStartupAgentFailure(_ fault: AgentChannelStartupFault, expectedStatus: Int32,
                                          expectedCode: ControlV2ErrorCode, expectedErrno: Int32? = nil) throws {
        let control = try socketPair()
        let agentSocket = try socketPair()
        defer { Darwin.close(control.1); Darwin.close(agentSocket.1) }
        var controlHostFD = control.0
        var agentHostFD = agentSocket.0
        let runner = try DisplayProfileRunner(displayFD: nil)
        defer {
            runner.teardown()
            if agentHostFD >= 0 { Darwin.close(agentHostFD) }
            if controlHostFD >= 0 { Darwin.close(controlHostFD) }
        }

        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30)
        let connection = ControlV2Connection(fd: controlHostFD, lifecycle: lifecycle, runner: runner, input: nil, agent: nil,
                                             agentChannel: nil, startupAgentFactory: { ownedFD in
            agentHostFD = -1
            return try TestAgentChannel(fd: ownedFD, startupFaultForTesting: fault)
        }, startupAgentFD: agentHostFD)
        let reader = ControlV2FrameReader(fd: control.1)
        send(ControlV2Frame(request: .hello, requestID: 0), to: control.1)
        // Send a later request in the same stream. Startup failure must stop frame processing before CONFIGURE.
        send(ControlV2Frame(request: .configure(ControlV2Configure()), requestID: 1), to: control.1)

        XCTAssertEqual(connection.run(), expectedStatus)
        XCTAssertNil(lifecycle.configuration)
        XCTAssertEqual(lifecycle.highestRequestID, 0)
        let responseCount = expectedCode == .ioError ? 1 : 2
        let failureFrames = try responses(responseCount, from: reader)
        if expectedCode == .hostFailure {
            XCTAssertEqual(failureFrames[0], .stateChanged(from: 1, to: 5, reason: 5))
        }
        guard case .error(let report) = failureFrames.last else { return XCTFail("startup failure ERROR expected") }
        XCTAssertEqual(report.code, expectedCode.rawValue)
        XCTAssertEqual(report.failedKind, 0)
        XCTAssertTrue(report.fatal)
        if let expectedErrno { XCTAssertEqual(report.aux0, UInt64(UInt32(bitPattern: expectedErrno))) }
        XCTAssertNotEqual(failureFrames.first, .ready(profile: 2))

        Darwin.close(controlHostFD)
        controlHostFD = -1
        XCTAssertNil(try reader.nextFrame(deadlineNs: DispatchTime.now().uptimeNanoseconds + 1_000_000_000),
                     "no READY or CONFIGURE response may follow startup failure")
        XCTAssertLessThan(fcntl(agentSocket.0, F_GETFD), 0, "failed initialization closes the transferred descriptor once")
    }

    private func helloPayload() -> [UInt8] {
        func le<T: FixedWidthInteger>(_ value: T) -> [UInt8] {
            withUnsafeBytes(of: value.littleEndian) { Array($0) }
        }
        return le(UInt16(1)) + le(UInt16(1)) + le(UInt32(0)) + le(UInt32(AgentProtocol.maxPayload))
            + [2, 0] + le(UInt16(0))
    }

    private func socketPair() throws -> (Int32, Int32) {
        var fds: [Int32] = [-1, -1]
        guard Darwin.socketpair(AF_UNIX, SOCK_STREAM, 0, &fds) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        return (fds[0], fds[1])
    }

    private func internetSocketPair() throws -> (Int32, Int32) {
        let listener = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard listener >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        defer { Darwin.close(listener) }
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr = in_addr(s_addr: inet_addr("127.0.0.1"))
        address.sin_port = 0
        let bound = withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.bind(listener, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, Darwin.listen(listener, 1) == 0 else {
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
        var actual = sockaddr_in()
        var actualLength = socklen_t(MemoryLayout<sockaddr_in>.size)
        let named = withUnsafeMutablePointer(to: &actual) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                getsockname(listener, $0, &actualLength)
            }
        }
        guard named == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        let client = Darwin.socket(AF_INET, SOCK_STREAM, 0)
        guard client >= 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        let connected = withUnsafePointer(to: &actual) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(client, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard connected == 0 else {
            let code = errno
            Darwin.close(client)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        let accepted = Darwin.accept(listener, nil, nil)
        guard accepted >= 0 else {
            let code = errno
            Darwin.close(client)
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(code))
        }
        return (client, accepted)
    }

    private func send(_ frame: ControlV2Frame, to fd: Int32) {
        send(frame.encoded(), to: fd)
    }

    private func send(_ bytes: [UInt8], to fd: Int32) {
        let sent = bytes.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
        XCTAssertEqual(sent, bytes.count)
    }

    private func responses(_ count: Int, from reader: ControlV2FrameReader) throws -> [ControlV2Response] {
        let deadlineNs = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        var result: [ControlV2Response] = []
        while result.count < count {
            guard DispatchTime.now().uptimeNanoseconds < deadlineNs else {
                throw NSError(domain: "ControlV2ConnectionFailure", code: Int(ETIMEDOUT))
            }
            guard let frame = try reader.nextFrame(deadlineNs: deadlineNs) else {
                throw NSError(domain: "ControlV2ConnectionFailure", code: Int(ECONNRESET))
            }
            let response = try ControlV2Response.parse(frame)
            if case .stats = response { continue }
            result.append(response)
        }
        return result
    }
}

private final class ControlV2FrameReader {
    private let fd: Int32
    private var decoder = ControlV2Decoder(direction: .towardController)
    private var pending: [ControlV2Frame] = []
    private var sawEOF = false

    init(fd: Int32) { self.fd = fd }

    func nextFrame(deadlineNs: UInt64) throws -> ControlV2Frame? {
        if !pending.isEmpty { return pending.removeFirst() }
        if sawEOF { return nil }
        var bytes = [UInt8](repeating: 0, count: 4_096)
        while pending.isEmpty {
            let nowNs = DispatchTime.now().uptimeNanoseconds
            guard nowNs < deadlineNs else {
                throw NSError(domain: "ControlV2ConnectionFailure", code: Int(ETIMEDOUT))
            }
            let remainingMs = min((deadlineNs - nowNs + 999_999) / 1_000_000, UInt64(Int32.max))
            var ready = pollfd(fd: fd, events: Int16(POLLIN | POLLHUP), revents: 0)
            let polled = Darwin.poll(&ready, 1, Int32(remainingMs))
            if polled < 0, errno == EINTR { continue }
            guard polled > 0 else {
                let code = polled == 0 ? ETIMEDOUT : errno
                throw NSError(domain: "ControlV2ConnectionFailure", code: Int(code))
            }
            let received = bytes.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, 0) }
            if received < 0, errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK { continue }
            guard received >= 0 else {
                throw NSError(domain: "ControlV2ConnectionFailure", code: Int(errno))
            }
            if received == 0 {
                try decoder.endOfStream()
                sawEOF = true
                return nil
            }
            decoder.append(Array(bytes[..<received]))
            while let decoded = try decoder.nextFrame() { pending.append(decoded.frame) }
        }
        return pending.removeFirst()
    }
}
