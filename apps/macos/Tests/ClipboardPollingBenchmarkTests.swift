import Darwin
import Foundation
import XCTest
import ODShared
@testable import OpenDesktop

/// Manual benchmark for S11-24. Run alone with `OD_CLIPBOARD_POLL_BENCH=1` at process nice -5.
/// It uses ClipboardSync's actual 500 ms main-runloop Timer and NSPasteboard adapter without changing the pasteboard.
final class ClipboardPollingBenchmarkTests: XCTestCase {
    func testSuccessfulCPUCompletionWaitsForRunnerButHasBoundedFallback() {
        var completion = ClipboardPollingCPUGateCompletion()
        XCTAssertFalse(completion.finish(success: true, at: 100))
        XCTAssertFalse(completion.runnerStopTimedOut(at: 109.999))
        XCTAssertTrue(completion.runnerStopTimedOut(at: 110))
    }

    func testFailedCPUCompletionRequestsImmediateStop() {
        var completion = ClipboardPollingCPUGateCompletion()
        XCTAssertTrue(completion.finish(success: false, at: 100))
        XCTAssertFalse(completion.runnerStopTimedOut(at: 200))
    }

    private func processCPUSeconds() -> (user: Double, system: Double) {
        var usage = rusage()
        precondition(getrusage(RUSAGE_SELF, &usage) == 0)
        return (
            Double(usage.ru_utime.tv_sec) + Double(usage.ru_utime.tv_usec) / 1_000_000,
            Double(usage.ru_stime.tv_sec) + Double(usage.ru_stime.tv_usec) / 1_000_000
        )
    }

    func testPollingCPUAgainstNoTimerBaseline() throws {
        guard ProcessInfo.processInfo.environment["OD_CLIPBOARD_POLL_BENCH"] == "1" else {
            throw XCTSkip("manual S11-24 CPU measurement")
        }
        let duration = 30.0
        for repetition in 1...3 {
            for polling in [false, true] {
                let sync = ClipboardSync(enabled: { true }, isActive: { true }, send: { _, _ in }, warn: {})
                if polling { sync.machineStateChanged(.running) }
                sync.agentCapabilitiesChanged(enabledBits: polling ? 1 : 0)
                let start = processCPUSeconds()
                let wallStart = ProcessInfo.processInfo.systemUptime
                while ProcessInfo.processInfo.systemUptime - wallStart < duration {
                    RunLoop.main.run(until: Date(timeIntervalSinceNow: 1))
                }
                let end = processCPUSeconds()
                if polling { sync.machineStateChanged(.stopped) }
                let wallSeconds = ProcessInfo.processInfo.systemUptime - wallStart
                print(String(format: "CLIPBOARD_POLL_BENCH repetition=%d mode=%@ wall_s=%.3f user_cpu_s=%.6f system_cpu_s=%.6f",
                             repetition, polling ? "active_500ms" : "no_timer", wallSeconds,
                             end.user - start.user, end.system - start.system))
            }
        }
    }
}
