import ODHostABI
import XCTest
@testable import od_vmhost

private final class AgentSessionIntegrationClock: AgentClock {
    let monotonicNs: UInt64 = 1_000_000_000
    let utcNs: Int64? = 1_700_000_000_000_000_000
}

/// Runs the real profile-32 guest CPU and production AgentService together through the session COM2 ABI.
final class AgentSessionIntegrationXCTests: XCTestCase {
    func testStage11AgentProbeCompletesHelloCapabilitiesOverSessionCOM2() throws {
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
        var service: AgentService?
        defer {
            service = nil
            if let channel { try? channel.close() }
            if let sessionHandle { _ = od_display_session_destroy(sessionHandle) }
        }

        channel = try SessionAgentChannel.acquire(session: session)
        var serviceConfiguration = AgentService.Configuration()
        serviceConfiguration.hostSessionID = 0x1122_3344_5566_7788
        service = AgentService(
            channel: try XCTUnwrap(channel),
            configuration: serviceConfiguration,
            clock: AgentSessionIntegrationClock()
        )
        service?.machineStarted()

        var halted = false
        for _ in 0..<512 {
            var report = od_display_step_report()
            report.abi_version = vmhost_display_abi_version_v1()
            report.struct_size = UInt32(OD_DISPLAY_STEP_REPORT_SIZE_V1)
            XCTAssertEqual(od_display_session_step(session, 64, &report), OD_DISPLAY_STATUS_OK.rawValue)
            XCTAssertGreaterThan(report.instructions_executed, 0, "guest CPU must make progress per quantum")

            _ = try XCTUnwrap(service).service()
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
            XCTAssertTrue(halted, "guest did not consume the host response and halt")
            XCTAssertEqual(agent.counters.hellosAccepted, 1)
            XCTAssertTrue(agent.present)
            XCTAssertEqual(agent.agentBuild, "probe-1")
            XCTAssertEqual(agent.enabledBits, AgentCapability.shutdown | AgentCapability.timeSet)
            XCTAssertTrue(agent.canShutdown)
            XCTAssertEqual(agent.counters.framesSent, 2, "CAPABILITIES and immediate TIME_SYNC were sent")
            XCTAssertEqual(agent.counters.timeSyncsSent, 1)
            XCTAssertEqual(agent.counters.timeSyncAcks, 1)
            XCTAssertEqual(agent.counters.timeSyncUnanswered, 0)
            XCTAssertEqual(agent.counters.lastTimeSyncStatus, 2, "probe does not set OS time")
            XCTAssertEqual(agent.counters.lastTimeSyncOffsetNs, -250_000_000)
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
