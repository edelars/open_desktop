import Darwin
import XCTest
import ODShared
@testable import od_vmhost

private func inputV2SocketPair() -> (host: Int32, ui: Int32) {
    var fds: [Int32] = [0, 0]
    precondition(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds) == 0)
    return (fds[0], fds[1])
}

private func inputV2Send(_ fd: Int32, _ bytes: [UInt8]) {
    switch InputSocket.send(fd: fd, bytes) {
    case .written: break
    case .wouldBlock: preconditionFailure("test socket unexpectedly blocked")
    case let .error(code): preconditionFailure("test socket send failed: \(code)")
    }
}

private func inputV2Receive(_ fd: Int32) -> [UInt8] {
    var bytes = [UInt8](repeating: 0, count: 48)
    let count = bytes.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, 0) }
    precondition(count >= 0)
    return Array(bytes.prefix(Int(count)))
}

final class InputTransportV2XCTests: XCTestCase {
    func testConInRunRejectsHaltBeforeExpectedFinalStage() {
        let chunk: UInt64 = 1_000_000
        XCTAssertTrue(OwnerConInRunOutcome.accepts(outcome: 1, retired: chunk, chunk: chunk,
                                                   allowHaltedAfterExpectedFrame: false))
        XCTAssertFalse(OwnerConInRunOutcome.accepts(outcome: 1, retired: chunk - 1, chunk: chunk,
                                                    allowHaltedAfterExpectedFrame: false))
        XCTAssertFalse(OwnerConInRunOutcome.accepts(outcome: 3, retired: 907_548, chunk: chunk,
                                                    allowHaltedAfterExpectedFrame: false),
                       "READY/DOWN cannot accept an early guest HALT")
        XCTAssertTrue(OwnerConInRunOutcome.accepts(outcome: 3, retired: 907_548, chunk: chunk,
                                                   allowHaltedAfterExpectedFrame: true),
                      "the final UP stage may halt only after its expected frame has already matched")
        XCTAssertFalse(OwnerConInRunOutcome.accepts(outcome: 4, retired: 0, chunk: chunk,
                                                    allowHaltedAfterExpectedFrame: true))
    }

    func testOwnerDrainCanPauseAfterEdgeAndKeepFollowingHead() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { nil })
        _ = inputV2Receive(uiFD)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true),
            .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: true)),
            .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: false)),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { nil })

        var pendingOwnerFrame = false
        var submitted: [InputRecord] = []
        host.drainToOwner(mode: { nil }, submit: { record, _ in
            submitted.append(record)
            if case let .usage(usage) = record, usage.down { pendingOwnerFrame = true }
            return .accepted
        }, serviceOwner: { true }, pauseWhen: { pendingOwnerFrame })
        XCTAssertEqual(submitted.count, 2, "FOCUS_GAINED and DOWN are accepted through the DOWN frame boundary")
        XCTAssertEqual(host.queue.records.count, 1, "UP remains the unchanged queue head until DOWN publication completes")
        guard case let .usage(queuedUp) = host.queue.records[0] else { return XCTFail("queued input head is not UP") }
        XCTAssertFalse(queuedUp.down)

        let pendingHead = host.queue.records
        var safePointCalls = 0
        for _ in 0..<2 {
            host.drainToOwner(mode: { nil }, submit: { record, _ in
                submitted.append(record)
                return .accepted
            }, serviceOwner: {
                safePointCalls += 1
                return true
            }, pauseWhen: { pendingOwnerFrame })
        }
        XCTAssertEqual(submitted.count, 2, "pending DOWN prevents submitting UP on later drains")
        XCTAssertEqual(safePointCalls, 0)
        XCTAssertEqual(host.queue.records, pendingHead, "the exact UP head remains until DOWN publication completes")

        pendingOwnerFrame = false
        host.drainToOwner(mode: { nil }, submit: { record, _ in submitted.append(record); return .accepted },
                          serviceOwner: { true })
        XCTAssertEqual(submitted.count, 3)
        XCTAssertEqual(host.queue.records.count, 0)
        Darwin.close(uiFD)
    }

    func testPausedOwnerDrainPreservesFullQueueHeadWithoutRunningSafePoint() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { nil })
        _ = inputV2Receive(uiFD)
        inputV2Send(uiFD, try InputTransportV2.Message.focus(gained: true).encoded())
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { nil })
        let queuedBeforePause = host.queue.records

        var submitCalls = 0
        var safePointCalls = 0
        host.drainToOwner(enabled: false, mode: { nil }, submit: { _, _ in
            submitCalls += 1
            return .retry // Models a full C ABI endpoint queue.
        }, serviceOwner: {
            safePointCalls += 1
            return true
        })
        XCTAssertEqual(submitCalls, 0, "paused input remains queued without touching the full owner queue")
        XCTAssertEqual(safePointCalls, 0, "paused input cannot run the machine while retrying QUEUE_FULL")
        XCTAssertEqual(host.queue.records, queuedBeforePause, "the same queue head is retained until resume")

        host.drainToOwner(enabled: true, mode: { nil }, submit: { _, _ in
            submitCalls += 1
            return .retry
        }, serviceOwner: {
            safePointCalls += 1
            return true
        })
        XCTAssertEqual(submitCalls, 9, "running drain performs one submit and its bounded eight retries")
        XCTAssertEqual(safePointCalls, 8)
        XCTAssertEqual(host.queue.records, queuedBeforePause, "QUEUE_FULL retains the unchanged head after bounded retries")
        Darwin.close(uiFD)
    }

    func testVMHostSelectsV2AndRejectsV1BeforePayload() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, InputMessage.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { nil })
        let reply = inputV2Receive(uiFD)
        XCTAssertEqual(reply.count, 16)
        XCTAssertEqual(reply[4], 2, "v2 receiver responds using its explicitly selected version")
        XCTAssertEqual(reply[6], 0, "version mismatch receives VERSION before close")
        XCTAssertNotNil(host.closeReason)
        Darwin.close(uiFD)
    }

    func testVMHostV2AcceptsAndQueuesCurrentPositionBeforeButton() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { InputDisplayMode(modeChangeCount: 4, width: 64, height: 48) })
        let accept = inputV2Receive(uiFD)
        XCTAssertEqual(accept[4], 2)
        XCTAssertEqual(accept[6], 2)

        let position = InputTransportV2.Motion(modeEpoch: 4, absX: 32_767, absY: 5_000, absValid: true)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true), .motion(position), .usage(InputUsage(page: InputUsagePage.button, id: 1, down: true)),
            .focus(gained: false),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { InputDisplayMode(modeChangeCount: 4, width: 64, height: 48) })
        XCTAssertNil(host.closeReason)
        XCTAssertEqual(host.queue.records.count, 4)
        guard case .focus(gained: true) = host.queue.records[0],
              case let .motion(motion) = host.queue.records[1],
              case let .usage(button) = host.queue.records[2] else {
            return XCTFail("v2 host queue order is not focus, position, button")
        }
        XCTAssertTrue(motion.absValid)
        XCTAssertEqual(motion.absX, 32_767)
        XCTAssertEqual(motion.absY, 5_000)
        XCTAssertEqual(motion.modeChangeCount, 4)
        XCTAssertEqual(button.page, InputUsagePage.button)
        XCTAssertEqual(button.id, 1)
        XCTAssertTrue(button.down)
        XCTAssertEqual(host.queue.records[3], .focus(gained: false), "FOCUS LOST releases pressed button state without needing an in-bounds UP")
        XCTAssertEqual(host.queue.state, .unfocused)
        Darwin.close(uiFD)
    }

    func testVMHostRejectsButtonDownWithoutCurrentPosition() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { InputDisplayMode(modeChangeCount: 1, width: 64, height: 48) })
        _ = inputV2Receive(uiFD)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true), .usage(InputUsage(page: InputUsagePage.button, id: 1, down: true)),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { InputDisplayMode(modeChangeCount: 1, width: 64, height: 48) })
        XCTAssertNotNil(host.closeReason)
        XCTAssertEqual(host.queue.records.count, 2, "DOWN was rejected; close queued FOCUS LOST after the preceding GAINED")
        XCTAssertFalse(host.queue.records.contains { if case .usage = $0 { true } else { false } }, "no button usage entered the queue")
        Darwin.close(uiFD)
    }

    func testVMHostRejectsButtonDownWithoutActiveDisplay() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { nil })
        _ = inputV2Receive(uiFD)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true), .usage(InputUsage(page: InputUsagePage.button, id: 1, down: true)),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { nil })
        XCTAssertNotNil(host.closeReason)
        XCTAssertFalse(host.queue.records.contains { if case .usage = $0 { true } else { false } }, "DOWN with no active display was rejected")
        Darwin.close(uiFD)
    }

    func testVMHostRejectsFourthButtonInV2() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { InputDisplayMode(modeChangeCount: 1, width: 64, height: 48) })
        _ = inputV2Receive(uiFD)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true),
            .motion(InputTransportV2.Motion(modeEpoch: 1, absX: 4_000, absY: 5_000, absValid: true)),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { InputDisplayMode(modeChangeCount: 1, width: 64, height: 48) })
        var rawFourthButton = InputMessage.usage(InputUsage(page: InputUsagePage.button, id: 4, down: true)).encoded()
        rawFourthButton[4] = 2
        inputV2Send(uiFD, rawFourthButton)
        host.service(revents: Int16(POLLIN), nowNs: 2, mode: { InputDisplayMode(modeChangeCount: 1, width: 64, height: 48) })
        XCTAssertNotNil(host.closeReason)
        XCTAssertFalse(host.queue.records.contains { if case let .usage(value) = $0 { value.id == 4 } else { false } })
        Darwin.close(uiFD)
    }

    func testVMHostRejectsDownWhenPositionEpochIsStale() throws {
        let (hostFD, uiFD) = inputV2SocketPair()
        let host = try InputHostChannel(fd: hostFD, protocolVersion: 2)
        inputV2Send(uiFD, try InputTransportV2.Message.hello.encoded())
        host.service(revents: Int16(POLLIN), nowNs: 0, mode: { InputDisplayMode(modeChangeCount: 2, width: 64, height: 48) })
        _ = inputV2Receive(uiFD)
        let records: [InputTransportV2.Message] = [
            .focus(gained: true),
            .motion(InputTransportV2.Motion(modeEpoch: 1, absX: 4_000, absY: 5_000, absValid: true)),
            .usage(InputUsage(page: InputUsagePage.button, id: 1, down: true)),
        ]
        inputV2Send(uiFD, try records.flatMap { try $0.encoded() })
        host.service(revents: Int16(POLLIN), nowNs: 1, mode: { InputDisplayMode(modeChangeCount: 2, width: 64, height: 48) })
        XCTAssertNotNil(host.closeReason)
        XCTAssertEqual(host.queue.records.count, 2, "stale position and DOWN were rejected; close queued FOCUS LOST")
        XCTAssertFalse(host.queue.records.contains { if case .usage = $0 { true } else { false } }, "no stale-position button usage entered the queue")
        Darwin.close(uiFD)
    }
}
