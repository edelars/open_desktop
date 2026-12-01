import XCTest
import ODShared
@testable import OpenDesktop

private final class FakePasteboard: ClipboardSync.Pasteboard {
    private(set) var changeCount = 1
    private(set) var text: String?
    private(set) var readCount = 0
    func readText() -> String? { readCount += 1; return text }
    func writeText(_ text: String) -> Bool {
        self.text = text
        changeCount += 1
        return true
    }
    func externalWrite(_ text: String) {
        self.text = text
        changeCount += 1
    }
}

final class ClipboardSyncTests: XCTestCase {
    func testOptInAndActiveWindowGateAndOutgoingGeneration() {
        let board = FakePasteboard()
        var enabled = false
        var active = true
        var sent: [ControlV2Clipboard] = []
        let sync = ClipboardSync(pasteboard: board, enabled: { enabled }, isActive: { active },
                                 send: { value, completion in
                                     sent.append(value)
                                     completion(.success(.ack(ControlV2Ack(ackedKind: ControlV2Kind.setClipboard.rawValue,
                                                                          state: ControlV2State.running.rawValue))))
                                 }, warn: {})
        sync.machineStateChanged(.running)
        defer { sync.machineStateChanged(.stopped) }

        board.externalWrite("one")
        sync.pollOnce()
        XCTAssertTrue(sent.isEmpty, "disabled machines do not read or send host clipboard data")

        enabled = true
        sync.agentCapabilitiesChanged(enabledBits: 1)
        active = false
        board.externalWrite("two")
        sync.pollOnce()
        XCTAssertTrue(sent.isEmpty, "an inactive machine window does not synchronize")

        active = true
        board.externalWrite("three")
        sync.pollOnce()
        board.externalWrite("four")
        sync.pollOnce()
        XCTAssertEqual(sent, [ControlV2Clipboard(generation: 1, text: Array("three".utf8)),
                              ControlV2Clipboard(generation: 2, text: Array("four".utf8))])
    }

    func testGuestValueWriteDoesNotEchoAndOversizeWarningIsOnce() {
        let board = FakePasteboard()
        var sent: [ControlV2Clipboard] = []
        var warnings = 0
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { true },
                                 send: { value, completion in
                                     sent.append(value)
                                     completion(.success(.ack(ControlV2Ack(ackedKind: ControlV2Kind.setClipboard.rawValue,
                                                                          state: ControlV2State.running.rawValue))))
                                 }, warn: { warnings += 1 })
        sync.machineStateChanged(.running)
        sync.agentCapabilitiesChanged(enabledBits: 1)
        defer { sync.machineStateChanged(.stopped) }

        let guest = ControlV2Clipboard(generation: 11, text: Array("guest".utf8))
        sync.receive(guest)
        XCTAssertEqual(board.text, "guest")
        board.externalWrite("guest")
        sync.pollOnce()
        XCTAssertTrue(sent.isEmpty, "the exact guest text/generation is suppressed at the pasteboard boundary")

        board.externalWrite(String(repeating: "x", count: 60_001))
        sync.pollOnce()
        board.externalWrite(String(repeating: "y", count: 60_002))
        sync.pollOnce()
        XCTAssertEqual(warnings, 1)
        XCTAssertTrue(sent.isEmpty)
    }

    func testInactiveGuestEventDoesNotModifyPasteboard() {
        let board = FakePasteboard()
        var active = false
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { active }, send: { _, _ in }, warn: {})
        sync.machineStateChanged(.running)
        sync.agentCapabilitiesChanged(enabledBits: 1)
        defer { sync.machineStateChanged(.stopped) }
        sync.receive(ControlV2Clipboard(generation: 1, text: Array("guest".utf8)))
        XCTAssertNil(board.text)
        active = true
        sync.receive(ControlV2Clipboard(generation: 2, text: Array("active".utf8)))
        XCTAssertEqual(board.text, "active")
    }

    func testNoAgentStatusStopsPollingAndWarnsOnlyOnce() {
        let board = FakePasteboard()
        var warnings = 0
        var sent: [ControlV2Clipboard] = []
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { true },
                                 send: { value, _ in sent.append(value) }, warn: {},
                                 warnAgentUnavailable: { warnings += 1 })
        sync.machineStateChanged(.starting)
        sync.machineStateChanged(.running)
        board.externalWrite("must stay local")
        sync.pollOnce()
        XCTAssertEqual(board.readCount, 0, "without an agent capability event the pasteboard is not polled")
        XCTAssertTrue(sent.isEmpty)

        sync.agentCapabilitiesChanged(enabledBits: 0)
        sync.agentCapabilitiesChanged(enabledBits: 0)
        sync.pollOnce()
        XCTAssertEqual(warnings, 1)
        XCTAssertEqual(board.readCount, 0, "known agent absence keeps the timer stopped")
        XCTAssertTrue(sent.isEmpty)

        sync.agentCapabilitiesChanged(enabledBits: 1)
        board.externalWrite("agent ready")
        sync.pollOnce()
        XCTAssertEqual(sent, [ControlV2Clipboard(generation: 1, text: Array("agent ready".utf8))])
        XCTAssertEqual(warnings, 1)
    }

    func testDelayedCompletionKeepsOnlyLatestAndSendsItAfterInflightCompletes() {
        let board = FakePasteboard()
        var sent: [ControlV2Clipboard] = []
        var completions: [(Result<ControlV2Reply, ControlClientError>) -> Void] = []
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { true },
                                 send: { value, completion in
                                     sent.append(value)
                                     completions.append(completion)
                                 }, warn: {})
        sync.machineStateChanged(.running)
        sync.agentCapabilitiesChanged(enabledBits: 1)
        defer { sync.machineStateChanged(.stopped) }

        board.externalWrite("first")
        sync.pollOnce()
        board.externalWrite("second")
        sync.pollOnce()
        board.externalWrite("latest")
        sync.pollOnce()
        XCTAssertEqual(sent.map(\.text), [Array("first".utf8)])

        let accepted = ControlV2Ack(ackedKind: ControlV2Kind.setClipboard.rawValue,
                                   state: ControlV2State.running.rawValue)
        completions.removeFirst()(.success(.ack(accepted)))
        XCTAssertEqual(sent.map(\.text), [Array("first".utf8), Array("latest".utf8)],
                       "a delayed ACK must release the bounded latest value, not lose changeCount updates")
        completions.removeFirst()(.success(.ack(accepted)))
        XCTAssertEqual(sent.count, 2)
    }

    func testTransientBusyRetainsLatestUntilNextPoll() {
        let board = FakePasteboard()
        var sent: [ControlV2Clipboard] = []
        var completions: [(Result<ControlV2Reply, ControlClientError>) -> Void] = []
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { true },
                                 send: { value, completion in
                                     sent.append(value)
                                     completions.append(completion)
                                 }, warn: {})
        sync.machineStateChanged(.running)
        sync.agentCapabilitiesChanged(enabledBits: 1)
        defer { sync.machineStateChanged(.stopped) }

        board.externalWrite("retry me")
        sync.pollOnce()
        let busy = ControlV2ErrorReport(code: .busy, failedKind: ControlV2Kind.setClipboard.rawValue,
                                        state: ControlV2State.running.rawValue)
        completions.removeFirst()(.failure(.refused(busy)))
        XCTAssertEqual(sent.count, 1)
        sync.pollOnce()
        XCTAssertEqual(sent, [ControlV2Clipboard(generation: 1, text: Array("retry me".utf8)),
                              ControlV2Clipboard(generation: 1, text: Array("retry me".utf8))])
    }

    func testEchoMarkerDoesNotSuppressAAfterInterveningHostText() {
        let board = FakePasteboard()
        var sent: [ControlV2Clipboard] = []
        let sync = ClipboardSync(pasteboard: board, enabled: { true }, isActive: { true },
                                 send: { value, completion in
                                     sent.append(value)
                                     completion(.success(.ack(ControlV2Ack(ackedKind: ControlV2Kind.setClipboard.rawValue,
                                                                          state: ControlV2State.running.rawValue))))
                                 }, warn: {})
        sync.machineStateChanged(.running)
        sync.agentCapabilitiesChanged(enabledBits: 1)
        defer { sync.machineStateChanged(.stopped) }

        sync.receive(ControlV2Clipboard(generation: 40, text: Array("A".utf8)))
        board.externalWrite("B")
        sync.pollOnce()
        board.externalWrite("A")
        sync.pollOnce()
        XCTAssertEqual(sent.map(\.text), [Array("B".utf8), Array("A".utf8)],
                       "the consumed guest A marker must not suppress a later A after host text B")
    }
}
