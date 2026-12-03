import ODHostABI
import XCTest
@testable import od_vmhost

private final class AgentSessionIntegrationClock: AgentClock {
    let monotonicNs: UInt64 = 1_000_000_000
    let utcNs: Int64? = 1_700_000_000_000_000_000
}

private final class AgentSessionRecordingChannel: AgentByteChannel {
    let base: SessionAgentChannel
    private(set) var writes: [[UInt8]] = []

    init(base: SessionAgentChannel) { self.base = base }
    func readFromGuest(maxCount: Int) throws -> [UInt8] { try base.readFromGuest(maxCount: maxCount) }
    func writeToGuest(_ bytes: [UInt8]) throws -> Int {
        writes.append(bytes)
        return try base.writeToGuest(bytes)
    }
}

/// Runs the real profile-32 guest CPU and production AgentService together through the session COM2 ABI.
final class AgentSessionIntegrationXCTests: XCTestCase {
    func testStage11AgentProbeSnapshotRefusesBeforeTerminalHalt() throws {
        let runner = try DisplayProfileRunner(displayFD: nil, stage11AgentProbeTest: true)
        defer { runner.teardown() }
        try runner.start(profile: OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue, screens: 1)

        XCTAssertThrowsError(try runner.stage11AgentProbeSnapshot()) {
            XCTAssertTrue(String(describing: $0).contains("did not reach HLT"), "unexpected error: \($0)")
        }
    }

    func testStage11AgentProbeCompletesHelloTimeSyncAndShutdownOverSessionCOM2() throws {
        var config = od_display_session_config()
        config.abi_version = vmhost_display_abi_version_v1()
        config.struct_size = UInt32(OD_DISPLAY_SESSION_CONFIG_SIZE_V1)
        config.profile = OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue
        var created: OpaquePointer?
        XCTAssertEqual(od_display_session_create(&config, &created), OD_DISPLAY_STATUS_OK.rawValue)
        var sessionHandle = created
        guard let session = sessionHandle else {
            XCTFail("profile-32 session was not created")
            return
        }

        var channel: SessionAgentChannel?
        var recordingChannel: AgentSessionRecordingChannel?
        var service: AgentService?
        defer {
            service = nil
            if let channel { try? channel.close() }
            if let sessionHandle { _ = od_display_session_destroy(sessionHandle) }
        }

        channel = try SessionAgentChannel.acquire(session: session)
        recordingChannel = AgentSessionRecordingChannel(base: try XCTUnwrap(channel))
        var serviceConfiguration = AgentService.Configuration()
        serviceConfiguration.hostSessionID = 0x1122_3344_5566_7788
        service = AgentService(
            channel: try XCTUnwrap(recordingChannel),
            configuration: serviceConfiguration,
            clock: AgentSessionIntegrationClock()
        )
        service?.machineStarted()

        var halted = false
        var shutdownStarted = false
        var shutdownOutcomes: [AgentShutdownOutcome] = []
        for _ in 0..<512 {
            var report = od_display_step_report()
            report.abi_version = vmhost_display_abi_version_v1()
            report.struct_size = UInt32(OD_DISPLAY_STEP_REPORT_SIZE_V1)
            XCTAssertEqual(od_display_session_step(session, 64, &report), OD_DISPLAY_STATUS_OK.rawValue)
            XCTAssertGreaterThan(report.instructions_executed, 0, "guest CPU must make progress per quantum")

            let agent = try XCTUnwrap(service)
            shutdownOutcomes += try agent.service()
            if agent.counters.timeSyncAcks == 1 && !shutdownStarted {
                agent.beginShutdown()
                shutdownStarted = true
            }
            XCTAssertEqual(service?.counters.errorsSent, 0)

            if report.outcome == OD_DISPLAY_STEP_HALTED.rawValue {
                halted = true
                break
            }
            XCTAssertEqual(report.outcome, OD_DISPLAY_STEP_BUDGET_EXHAUSTED.rawValue)
        }

        weak var releasedService: AgentService?
        do {
            let agent = try XCTUnwrap(service)
            releasedService = agent
            XCTAssertTrue(halted, "guest did not complete the host shutdown dialogue and halt")
            XCTAssertTrue(shutdownStarted)
            XCTAssertEqual(shutdownOutcomes, [.done])
            XCTAssertEqual(agent.counters.hellosAccepted, 1)
            XCTAssertTrue(agent.present)
            XCTAssertEqual(agent.agentBuild, "probe-1")
            XCTAssertEqual(agent.enabledBits, AgentCapability.shutdown | AgentCapability.timeSet)
            XCTAssertTrue(agent.canShutdown)
            XCTAssertEqual(agent.counters.framesSent, 3, "CAPABILITIES, immediate TIME_SYNC, and SHUTDOWN_REQUEST were sent")
            XCTAssertEqual(agent.counters.timeSyncsSent, 1)
            XCTAssertEqual(agent.counters.timeSyncAcks, 1)
            XCTAssertEqual(agent.counters.timeSyncUnanswered, 0)
            XCTAssertEqual(agent.counters.lastTimeSyncStatus, 2, "probe does not set OS time")
            XCTAssertEqual(agent.counters.lastTimeSyncOffsetNs, -250_000_000)
            XCTAssertEqual(agent.counters.shutdownRequestsSent, 1)
            XCTAssertEqual(agent.counters.shutdownAcksAccepted, 1)
            XCTAssertEqual(agent.counters.shutdownDoneAccepted, 1)
            XCTAssertEqual(agent.counters.lastShutdownSeq, 2)
            XCTAssertEqual(agent.counters.framesReceived, 4, "HELLO, TIME_SYNC_ACK, SHUTDOWN_ACK and SHUTDOWN_DONE")
            XCTAssertFalse(agent.shutdownInFlight)
            let request = try XCTUnwrap(recordingChannel?.writes.last)
            XCTAssertEqual(request, AgentFrame(type: .shutdownRequest, seq: 2,
                                               payload: AgentPayload.shutdownRequest(hostTimeoutMs: 90_000)).encoded())
            XCTAssertEqual(agent.counters.bytesRefusedByChannel, 0)
        }

        // Release the service, owned channel reference, then the engine session in that order.
        service = nil
        XCTAssertNil(releasedService, "service must be released before its channel and session")
        try XCTUnwrap(channel).close()
        channel = nil
        XCTAssertEqual(od_display_session_destroy(session), OD_DISPLAY_STATUS_OK.rawValue)
        sessionHandle = nil
    }
}
