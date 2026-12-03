import XCTest
import ODShared
@testable import od_vmhost

// Unit tests of the host side of the guest agent protocol v1 (apps/vmhost/Sources/AgentProtocol.swift, AgentService.swift;
// protocols/guest/AGENT_PROTOCOL_V1.md, S11-22). The channel and the clocks are fakes: no ABI, no sockets, no guest.
// Run with `swift test --filter AgentServiceXCTests` from apps/.

private final class FakeChannel: AgentByteChannel {
    var fromGuest: [UInt8] = []
    var toGuest: [UInt8] = []
    /// Bytes the host may still write; nil is unlimited.
    var room: Int?

    func readFromGuest(maxCount: Int) throws -> [UInt8] {
        let count = min(maxCount, fromGuest.count)
        defer { fromGuest.removeFirst(count) }
        return Array(fromGuest[..<count])
    }

    func writeToGuest(_ bytes: [UInt8]) throws -> Int {
        let accepted = min(bytes.count, room ?? bytes.count)
        toGuest += bytes[..<accepted]
        if let room { self.room = room - accepted }
        return accepted
    }
}

private final class FakeClock: AgentClock {
    var monotonicNs: UInt64 = 1_000_000_000
    var utcNs: Int64? = 1_700_000_000_000_000_000
    func advance(seconds: Double) { monotonicNs += UInt64(seconds * 1e9) }
}

private func le<T: FixedWidthInteger>(_ value: T) -> [UInt8] { withUnsafeBytes(of: value.littleEndian) { Array($0) } }

private func helloPayload(protoMin: UInt16 = 1, protoMax: UInt16 = 1, bits: UInt32 = 0xF, maxPayload: UInt32 = 61_440,
                          osKind: UInt8 = 2, build: String = "probe-1") -> [UInt8] {
    let buildBytes = Array(build.utf8)
    return le(protoMin) + le(protoMax) + le(bits) + le(maxPayload) + [osKind, 0] + le(UInt16(buildBytes.count)) + buildBytes
}

final class AgentServiceXCTests: XCTestCase {
    private var channel = FakeChannel()
    private var clock = FakeClock()
    private var service: AgentService!

    override func setUp() {
        channel = FakeChannel()
        clock = FakeClock()
        var configuration = AgentService.Configuration()
        configuration.hostSessionID = 0x1122_3344_5566_7788
        configuration.allowedBits |= AgentCapability.fileDrop
        service = AgentService(channel: channel, configuration: configuration, clock: clock)
        service.machineStarted()
    }

    /// Everything the host wrote, parsed (the host side writes whole frames unless the channel refuses bytes).
    private func sent() -> [AgentFrame] {
        var parser = AgentStreamParser()
        parser.receiveLimit = AgentProtocol.maxPayload
        parser.append(channel.toGuest, nowNs: 0)
        channel.toGuest.removeAll()
        var frames: [AgentFrame] = []
        while case .frame(let frame)? = parser.next(nowNs: 0) { frames.append(frame) }
        return frames
    }

    private func guestSends(_ type: AgentFrameType, seq: UInt32, _ payload: [UInt8]) throws -> [AgentShutdownOutcome] {
        channel.fromGuest += AgentFrame(type: type, seq: seq, payload: payload).encoded()
        return try service.service()
    }

    private func hello(bits: UInt32 = 0xF, maxPayload: UInt32 = 61_440) throws {
        _ = try guestSends(.hello, seq: 1, helloPayload(bits: bits, maxPayload: maxPayload))
    }

    func testFileDropFreshnessFreezesAtPauseWithoutRevivingExpiredSession() throws {
        try hello(bits: AgentCapability.fileDrop)
        clock.advance(seconds: 29)
        service.machinePaused()
        clock.advance(seconds: 100)
        XCTAssertTrue(service.canAcceptFileDrop)
        service.machineResumed()
        clock.advance(seconds: 2)
        service.machinePaused()
        XCTAssertFalse(service.canAcceptFileDrop)
    }

    func testFileTransferOneMiBAndEmpty() throws {
        try hello(bits: AgentCapability.fileDrop)
        _ = sent()
        let patterned = (0..<1_048_576).map { UInt8((($0 / 4096) + ($0 % 251)) % 256) }
        for bytes in [patterned, []] {
            XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "test.bin", bytes: bytes))))
            let offer = try XCTUnwrap(sent().first)
            let id = offer.payload.readLE(UInt64.self, at: 0)
            XCTAssertNotEqual(id, 0)
            XCTAssertEqual(offer.payload.readLE(UInt64.self, at: 8), UInt64(bytes.count))
            XCTAssertEqual(Array(offer.payload[24...]), Array("test.bin".utf8))
            _ = try guestSends(.fileOfferReply, seq: offer.seq, le(id) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(4096)))
            var offset = 0
            var received: [UInt8] = []
            while offset < bytes.count {
                let chunk = try XCTUnwrap(sent().first)
                XCTAssertEqual(chunk.type, AgentFrameType.fileChunk.rawValue)
                XCTAssertEqual(chunk.payload.readLE(UInt64.self, at: 8), UInt64(offset))
                let count = Int(chunk.payload.readLE(UInt32.self, at: 16))
                XCTAssertEqual(Array(chunk.payload[20...]), Array(bytes[offset..<(offset + count)]))
                received += chunk.payload[20...]
                offset += count
                _ = try guestSends(.fileChunkAck, seq: chunk.seq, le(id) + le(UInt64(offset)) + le(UInt16(0)) + [UInt8](repeating: 0, count: 6))
            }
            XCTAssertEqual(received, bytes)
            let done = try XCTUnwrap(sent().first)
            XCTAssertEqual(done.type, AgentFrameType.fileDone.rawValue)
            XCTAssertEqual(done.payload.readLE(UInt64.self, at: 8), UInt64(bytes.count))
            XCTAssertEqual(done.payload.readLE(UInt32.self, at: 16), AgentCRC32.checksum(bytes))
            let name = Array("test.bin".utf8)
            _ = try guestSends(.fileResult, seq: done.seq, le(id) + le(UInt16(0)) + le(UInt16(name.count)) + le(UInt32(0)) + name)
            XCTAssertEqual(service.fileTransferOutcome, .saved("test.bin"))
        }
    }

    func testFileTransferRejectionRetriesCancelAndReset() throws {
        try hello(bits: AgentCapability.fileDrop)
        _ = sent()
        XCTAssertNil(AgentService.PreparedFileTransfer.prepare(name: "../bad", bytes: []))
        XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: [1]))))
        var offer = try XCTUnwrap(sent().first)
        var id = offer.payload.readLE(UInt64.self, at: 0)
        _ = try guestSends(.fileOfferReply, seq: offer.seq, le(id) + le(UInt16(4)) + le(UInt16(0)) + le(UInt32(0)))
        XCTAssertEqual(service.fileTransferOutcome, .rejected(4))
        XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: [1]))))
        offer = try XCTUnwrap(sent().first)
        id = offer.payload.readLE(UInt64.self, at: 0)
        _ = try guestSends(.fileOfferReply, seq: offer.seq + 1, le(id) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(4096)))
        XCTAssertNotNil(service.fileTransferProgress)
        for _ in 0..<2 {
            clock.advance(seconds: 5)
            _ = try service.service()
            XCTAssertTrue(sent().contains { $0.encoded() == offer.encoded() })
        }
        clock.advance(seconds: 5)
        _ = try service.service()
        XCTAssertEqual(service.fileTransferOutcome, .timedOut)
        XCTAssertTrue(sent().contains { $0.type == AgentFrameType.fileCancel.rawValue })
        XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: []))))
        _ = sent()
        try service.cancelFileTransfer()
        XCTAssertEqual(service.fileTransferOutcome, .cancelled)
        XCTAssertEqual(sent().first?.type, AgentFrameType.fileCancel.rawValue)
        XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: []))))
        _ = sent()
        try hello(bits: AgentCapability.fileDrop)
        XCTAssertEqual(service.fileTransferOutcome, .interrupted)
    }

    func testFileTransferPausedDeadlineAndMismatchedID() throws {
        try hello(bits: AgentCapability.fileDrop)
        _ = sent()
        XCTAssertTrue(try service.beginFileTransfer(XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: [1]))))
        let offer = try XCTUnwrap(sent().first)
        let id = offer.payload.readLE(UInt64.self, at: 0)
        _ = try guestSends(.fileOfferReply, seq: offer.seq, le(id ^ UInt64(1)) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(4096)))
        service.machinePaused()
        clock.advance(seconds: 100)
        _ = try service.service()
        service.machineResumed()
        _ = try service.service()
        XCTAssertTrue(sent().isEmpty)
        clock.advance(seconds: 5)
        _ = try service.service()
        XCTAssertEqual(sent().first?.encoded(), offer.encoded())
    }

    func testFileWriteErrorCancelsBeforeNextOffer() throws {
        try hello(bits: AgentCapability.fileDrop)
        _ = sent()
        let prepared = try XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: [1]))
        XCTAssertTrue(try service.beginFileTransfer(prepared))
        let offer = try XCTUnwrap(sent().first)
        let id = offer.payload.readLE(UInt64.self, at: 0)
        _ = try guestSends(.fileOfferReply, seq: offer.seq, le(id) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(4096)))
        let chunk = try XCTUnwrap(sent().first)
        _ = try guestSends(.fileChunkAck, seq: chunk.seq, le(id) + le(UInt64(0)) + le(UInt16(2)) + [UInt8](repeating: 0, count: 6))
        XCTAssertEqual(service.fileTransferOutcome, .failed(2))
        XCTAssertTrue(try service.beginFileTransfer(prepared))
        let frames = sent()
        XCTAssertEqual(frames.map(\.type), [AgentFrameType.fileCancel.rawValue, AgentFrameType.fileOffer.rawValue])
        XCTAssertEqual(frames[0].payload, le(id) + le(UInt16(3)) + [UInt8](repeating: 0, count: 6))
    }

    func testFileRequestErrorSendsCancel() throws {
        try hello(bits: AgentCapability.fileDrop)
        _ = sent()
        let prepared = try XCTUnwrap(AgentService.PreparedFileTransfer.prepare(name: "a", bytes: [1]))
        XCTAssertTrue(try service.beginFileTransfer(prepared))
        let offer = try XCTUnwrap(sent().first)
        let id = offer.payload.readLE(UInt64.self, at: 0)
        _ = try guestSends(.error, seq: offer.seq, AgentPayload.error(code: .invalidPayload, offendingType: offer.type, detail: 0))
        XCTAssertEqual(sent().first?.payload, le(id) + le(UInt16(3)) + [UInt8](repeating: 0, count: 6))
        XCTAssertNotNil(service.fileTransferOutcome)
    }

    // MARK: codec

    func testCRC32CheckValueAndTheExampleOfTheSpecification() {
        XCTAssertEqual(AgentCRC32.checksum(Array("123456789".utf8)), 0xCBF4_3926)
        XCTAssertEqual(AgentCRC32.checksum([UInt8]()), 0)
        // Section 2: PING, seq 1, nonce 0x0123456789ABCDEF.
        let frame = AgentFrame(type: .ping, seq: 1, payload: le(UInt64(0x0123_4567_89AB_CDEF))).encoded()
        XCTAssertEqual(frame, [0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00,
                               0x47, 0xe2, 0x3b, 0x44, 0x25, 0x98, 0x36, 0xb1, 0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 0x01])
    }

    // MARK: stream parser (section 7, the cases the test list requires)

    private func parseAll(_ bytes: [UInt8], limit: Int = AgentProtocol.maxPayload, now: UInt64 = 0) -> ([AgentParsed], AgentStreamParser) {
        var parser = AgentStreamParser()
        parser.receiveLimit = limit
        parser.append(bytes, nowNs: now)
        var results: [AgentParsed] = []
        while let next = parser.next(nowNs: now) { results.append(next) }
        return (results, parser)
    }

    func testGarbageBeforeAFrameAndTwoFramesInARow() {
        let a = AgentFrame(type: .ping, seq: 1, payload: le(UInt64(1)))
        let b = AgentFrame(type: .pong, seq: 2, payload: le(UInt64(2)))
        let (results, parser) = parseAll(Array("OD garbage OO".utf8) + a.encoded() + b.encoded())
        XCTAssertEqual(results, [.frame(a), .frame(b)])
        XCTAssertEqual(parser.counters.droppedBytes, 13)
        XCTAssertTrue(parser.buffer.isEmpty)
    }

    func testATruncatedFrameTimesOutAndTheNextFrameIsFound() {
        let good = AgentFrame(type: .ping, seq: 5, payload: le(UInt64(5)))
        var parser = AgentStreamParser()
        let truncated = Array(AgentFrame(type: .ping, seq: 4, payload: le(UInt64(4))).encoded().prefix(28))
        parser.append(truncated, nowNs: 0)
        XCTAssertNil(parser.next(nowNs: 1_000_000_000))
        XCTAssertEqual(parser.byteDeadline(), AgentStreamParser.byteTimeoutNs)
        // T_BYTE runs out: the candidate is dropped by its first byte and the rest is scanned again (nothing complete).
        XCTAssertNil(parser.next(nowNs: AgentStreamParser.byteTimeoutNs))
        XCTAssertEqual(parser.counters.byteTimeouts, 1)
        parser.append(good.encoded(), nowNs: 3_000_000_000)
        XCTAssertEqual(parser.next(nowNs: 3_000_000_000), .frame(good))
    }

    func testAFrameInsideThePayloadOfABrokenFrameAndMagicInsideAPayload() {
        let inner = AgentFrame(type: .pong, seq: 9, payload: le(UInt64(9)))
        // A header that claims 32 payload bytes, then the real frame (32 bytes) as its "payload", with a wrong payload CRC.
        var header = AgentProtocol.magic + le(UInt16(1)) + le(UInt16(3)) + le(UInt32(8)) + le(UInt32(32)) + le(UInt32(0xDEAD_BEEF))
        header += le(AgentCRC32.checksum(header))
        let (results, parser) = parseAll(header + inner.encoded())
        XCTAssertEqual(results, [.frame(inner)])
        XCTAssertEqual(parser.counters.payloadCRCErrors, 1)
        // ODAG inside a payload does not split a valid frame.
        let carrier = AgentFrame(type: .ping, seq: 1, payload: Array("ODAGODAG".utf8))
        XCTAssertEqual(parseAll(carrier.encoded()).0, [.frame(carrier)])
    }

    func testACorruptedLengthAndAMaximalFrameAndAFrameAboveTheLimit() {
        var bytes = AgentFrame(type: .ping, seq: 1, payload: le(UInt64(1))).encoded()
        bytes[12] = 0x09 // length 9: the header CRC no longer matches, the parser does not wait for 9 bytes
        let good = AgentFrame(type: .ping, seq: 2, payload: le(UInt64(2)))
        let (results, parser) = parseAll(bytes + good.encoded())
        XCTAssertEqual(results, [.frame(good)])
        XCTAssertEqual(parser.counters.headerCRCErrors, 1)
        let maximal = AgentFrame(type: .clipboardSet, seq: 3, payload: [UInt8](repeating: 0x41, count: AgentProtocol.maxPayload))
        XCTAssertEqual(parseAll(maximal.encoded()).0, [.frame(maximal)])
        // Above the declared receive limit: refused with the limit, then scanning goes on.
        let large = AgentFrame(type: .clipboardSet, seq: 4, payload: [UInt8](repeating: 0x42, count: 2_000))
        XCTAssertEqual(parseAll(large.encoded() + good.encoded(), limit: 1_024).0.first, .tooLarge(seq: 4, type: 0x30, limit: 1_024))
        XCTAssertTrue(parseAll(large.encoded() + good.encoded(), limit: 1_024).0.contains(.frame(good)))
    }

    func testOversizedErrorFramesAreDiscardedAndParserFindsTheNextFrame() {
        let oversizedError = AgentFrame(version: 2, rawType: AgentFrameType.error.rawValue, seq: 4,
                                        payload: [UInt8](repeating: 0x41, count: 2_000))
        let hello = AgentFrame(type: .hello, seq: 5, payload: helloPayload())
        let ordinaryOversized = AgentFrame(type: .clipboardSet, seq: 6,
                                           payload: [UInt8](repeating: 0x42, count: 2_000))

        let (errorResults, errorParser) = parseAll(oversizedError.encoded() + hello.encoded(), limit: 1_024)
        XCTAssertEqual(errorResults, [.frame(hello)])
        XCTAssertEqual(errorParser.counters.tooLarge, 1)

        let (ordinaryResults, ordinaryParser) = parseAll(ordinaryOversized.encoded() + hello.encoded(), limit: 1_024)
        XCTAssertEqual(ordinaryResults, [.tooLarge(seq: 6, type: AgentFrameType.clipboardSet.rawValue, limit: 1_024), .frame(hello)])
        XCTAssertEqual(ordinaryParser.counters.tooLarge, 1)
    }

    // MARK: HELLO, CAPABILITIES, TIME_SYNC

    func testHelloGetsCapabilitiesAndATimeSync() throws {
        let helloGolden: [UInt8] = [
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x17, 0x00,
            0x00, 0x00, 0x84, 0xa3, 0xa0, 0x7f, 0xe5, 0x63, 0xdd, 0xc3, 0x01, 0x00, 0x01, 0x00,
            0x0f, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x02, 0x00, 0x07, 0x00, 0x70, 0x72,
            0x6f, 0x62, 0x65, 0x2d, 0x31,
        ]
        let capabilitiesGolden: [UInt8] = [
            0x4f, 0x44, 0x41, 0x47, 0x01, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x18, 0x00,
            0x00, 0x00, 0xb5, 0x9b, 0xf2, 0x1a, 0x7f, 0xd5, 0x26, 0xb1, 0x01, 0x00, 0x00, 0x00,
            0x0e, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x00, 0x3c, 0x00, 0x00, 0x00, 0x88, 0x77,
            0x66, 0x55, 0x44, 0x33, 0x22, 0x11,
        ]
        XCTAssertEqual(AgentFrame(type: .hello, seq: 1, payload: helloPayload()).encoded(), helloGolden)
        try hello()
        let frames = sent()
        XCTAssertEqual(frames.map(\.type), [AgentFrameType.capabilities.rawValue, AgentFrameType.timeSync.rawValue])
        let capabilities = frames[0]
        XCTAssertEqual(capabilities.seq, 1)
        XCTAssertEqual(capabilities.payload.readLE(UInt16.self, at: 0), 1)
        // This test configuration opts into file drop; clipboard remains opt-in.
        XCTAssertEqual(capabilities.payload.readLE(UInt32.self, at: 4), AgentCapability.shutdown | AgentCapability.timeSet | AgentCapability.fileDrop)
        XCTAssertEqual(capabilities.payload.readLE(UInt32.self, at: 8), 61_440)
        XCTAssertEqual(capabilities.payload.readLE(UInt32.self, at: 12), 60)
        XCTAssertEqual(capabilities.payload.readLE(UInt64.self, at: 16), 0x1122_3344_5566_7788)
        XCTAssertEqual(capabilities.encoded(), capabilitiesGolden)
        let sync = frames[1]
        XCTAssertEqual(sync.payload.count, 24)
        XCTAssertEqual(Int64(bitPattern: sync.payload.readLE(UInt64.self, at: 0)), clock.utcNs)
        XCTAssertEqual(sync.payload.readLE(UInt64.self, at: 8), clock.monotonicNs)
        XCTAssertEqual(sync.payload.readLE(UInt32.self, at: 16), 1)
        XCTAssertEqual(sync.payload.readLE(UInt32.self, at: 20), 0)
        XCTAssertTrue(service.present)
        XCTAssertTrue(service.canShutdown)
        XCTAssertEqual(service.agentBuild, "probe-1")
        // TIME_SYNC_ACK with the seq of the request.
        _ = try guestSends(.timeSyncAck, seq: sync.seq, le(UInt32(1)) + le(UInt32(0)) + le(Int64(-250_000_000)))
        XCTAssertEqual(service.counters.timeSyncAcks, 1)
        XCTAssertEqual(service.counters.lastTimeSyncStatus, 1)
        XCTAssertEqual(service.counters.lastTimeSyncOffsetNs, -250_000_000)
    }

    func testFramesBeforeHelloAndInvalidHellosAreRefused() throws {
        _ = try guestSends(.ping, seq: 7, le(UInt64(1)))
        var frames = sent()
        XCTAssertEqual(frames.count, 1)
        XCTAssertEqual(frames[0].type, AgentFrameType.error.rawValue)
        XCTAssertEqual(frames[0].seq, 7)
        XCTAssertEqual(frames[0].payload, le(UInt16(5)) + le(UInt16(3)) + le(UInt32(0))) // not_ready, offending PING
        // A version range without 1, a bad os_kind, a build with NUL, max_payload below 1 024.
        _ = try guestSends(.hello, seq: 8, helloPayload(protoMin: 2, protoMax: 3))
        _ = try guestSends(.hello, seq: 9, helloPayload(osKind: 3))
        _ = try guestSends(.hello, seq: 10, helloPayload(build: "a\u{0}b"))
        _ = try guestSends(.hello, seq: 11, helloPayload(maxPayload: 512))
        frames = sent()
        XCTAssertEqual(frames.map { $0.payload.readLE(UInt16.self, at: 0) }, [1, 3, 3, 3])
        XCTAssertEqual(frames.map { $0.payload.readLE(UInt32.self, at: 4) }, [1, 12, 16, 8])
        XCTAssertFalse(service.present)
        // Unknown type, a type in the wrong direction, a wrong version: ERROR, the stream goes on.
        _ = try guestSends(.capabilities, seq: 12, [UInt8](repeating: 0, count: 24))
        channel.fromGuest += AgentFrame(version: 2, rawType: 1, seq: 13, payload: helloPayload()).encoded()
        channel.fromGuest += AgentFrame(version: 1, rawType: 0x0100, seq: 14, payload: []).encoded()
        _ = try service.service()
        frames = sent()
        XCTAssertEqual(frames.map { $0.payload.readLE(UInt16.self, at: 0) }, [2, 1, 2])
        XCTAssertTrue(frames.allSatisfy { $0.version == 1 })
        // No answer to an ERROR.
        _ = try guestSends(.error, seq: 15, le(UInt16(8)) + le(UInt16(0)) + le(UInt32(0)))
        XCTAssertEqual(sent(), [])
    }

    func testPingPongPresenceAndPeriodicTimeSync() throws {
        try hello()
        _ = sent()
        // The agent PINGs: PONG with the same seq and nonce.
        _ = try guestSends(.ping, seq: 2, le(UInt64(0xABCD)))
        XCTAssertEqual(sent(), [AgentFrame(type: .pong, seq: 2, payload: le(UInt64(0xABCD)))])
        // 10 s: the host PINGs.
        clock.advance(seconds: 10)
        _ = try service.service()
        let ping = sent()
        XCTAssertEqual(ping.map(\.type), [AgentFrameType.ping.rawValue])
        _ = try guestSends(.pong, seq: ping[0].seq, ping[0].payload)
        XCTAssertEqual(service.counters.pongsReceived, 1)
        // 60 s after HELLO: periodic TIME_SYNC (reason 3); the first one was not answered. The agent PINGs every 10 s meanwhile.
        var periodic: [AgentFrame] = []
        for step in 0..<5 {
            clock.advance(seconds: 10)
            _ = try guestSends(.ping, seq: 40 + UInt32(step), le(UInt64(step)))
            periodic += sent().filter { $0.type == AgentFrameType.timeSync.rawValue }
        }
        XCTAssertEqual(periodic.map { $0.payload.readLE(UInt32.self, at: 16) }, [3])
        XCTAssertEqual(service.counters.timeSyncUnanswered, 1)
        // 30 s of silence: the agent is absent and SHUTDOWN is not possible.
        clock.advance(seconds: 30)
        _ = try service.service()
        XCTAssertFalse(service.present)
        XCTAssertFalse(service.canShutdown)
        XCTAssertEqual(service.counters.agentLost, 1)
    }

    func testPauseFreezesTheTimersAndResumeSendsTimeSync() throws {
        try hello()
        _ = sent()
        clock.advance(seconds: 5)
        service.machinePaused()
        clock.advance(seconds: 600)
        _ = try service.service()
        XCTAssertEqual(sent(), [])
        XCTAssertNil(service.nextDeadlineNs())
        service.machineResumed()
        XCTAssertTrue(service.present, "a pause is not a break of the channel")
        let resumed = sent()
        XCTAssertEqual(resumed.map { $0.payload.readLE(UInt32.self, at: 16) }, [2])
        // 5 s were left of the PING period.
        clock.advance(seconds: 4.9)
        _ = try service.service()
        XCTAssertEqual(sent().filter { $0.type == AgentFrameType.ping.rawValue }.count, 0)
        clock.advance(seconds: 0.2)
        _ = try service.service()
        XCTAssertEqual(sent().filter { $0.type == AgentFrameType.ping.rawValue }.count, 1)
    }

    func testClipboardFromTheAgentIsRefusedWhenOptInIsDisabled() throws {
        try hello()
        _ = sent()
        let disabledRequest = le(UInt32(1)) + le(UInt32(2)) + Array("hi".utf8)
        _ = try guestSends(.clipboardSet, seq: 3, disabledRequest)
        let reply = sent()
        XCTAssertEqual(reply, [AgentFrame(type: .clipboardAck, seq: 3, payload: le(UInt32(1)) + le(UInt16(1)) + le(UInt16(0)))])
        service.configureClipboardSync(true)
        _ = try guestSends(.clipboardSet, seq: 3, disabledRequest)
        XCTAssertEqual(sent(), reply, "a cached nonzero status is replayed exactly after configuration changes")
        XCTAssertNil(service.takeClipboardChange(), "replaying a refused request does not accept its old payload")
        _ = try guestSends(.clipboardSet, seq: 0, ControlV2Clipboard(generation: 2, text: Array("zero".utf8)).encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt16(3)) + le(UInt16(0x30)) + le(UInt32(0)))
        XCTAssertNil(service.takeClipboardChange(), "seq zero is rejected before clipboard action")
        _ = try guestSends(.clipboardSet, seq: 4, le(UInt32(2)) + le(UInt32(2)) + [0xC3, 0x28])
        XCTAssertEqual(sent().first?.payload.readLE(UInt16.self, at: 4), 3)
        // text_len and the length of the payload disagree: ERROR invalid_payload at offset 4.
        let malformed = le(UInt32(3)) + le(UInt32(9)) + Array("hi".utf8)
        _ = try guestSends(.clipboardSet, seq: 5, malformed)
        let firstError = try XCTUnwrap(sent().first)
        XCTAssertEqual(firstError.payload, le(UInt16(3)) + le(UInt16(0x30)) + le(UInt32(4)))
        _ = try guestSends(.clipboardSet, seq: 5, malformed)
        XCTAssertEqual(sent(), [firstError], "invalid payload retries replay the same ERROR without reparsing side effects")
    }

    func testOptedInClipboardAcceptsValidGuestTextAndSuppressesEcho() throws {
        service.configureClipboardSync(true)
        try hello()
        let capabilities = sent().first { $0.type == AgentFrameType.capabilities.rawValue }
        XCTAssertNotNil(capabilities)
        XCTAssertNotEqual(capabilities!.payload.readLE(UInt32.self, at: 4) & AgentCapability.clipboard, 0)

        let value = ControlV2Clipboard(generation: 7, text: Array("guest text".utf8))
        _ = try guestSends(.clipboardSet, seq: 40, value.encoded())
        XCTAssertEqual(sent(), [AgentFrame(type: .clipboardAck, seq: 40,
                                            payload: le(UInt32(7)) + le(UInt16(0)) + le(UInt16(0)))])
        XCTAssertEqual(service.takeClipboardChange(), value)

        _ = try guestSends(.clipboardSet, seq: 41, value.encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt32(7)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertNil(service.takeClipboardChange(), "duplicate guest generation/text is not re-published")
        XCTAssertEqual(service.counters.clipboardEchoesSuppressed, 1)

        let retriedText = ControlV2Clipboard(generation: 8, text: value.text)
        _ = try guestSends(.clipboardSet, seq: 42, retriedText.encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt32(8)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertNil(service.takeClipboardChange(), "guest echo with a new sender generation is suppressed by text")
        XCTAssertEqual(service.counters.clipboardEchoesSuppressed, 2)

        XCTAssertTrue(service.enqueueClipboard(ControlV2Clipboard(generation: 99, text: value.text)),
                       "mirroring accepted guest text with the host's independent generation is coalesced away")
        _ = try service.service()
        XCTAssertTrue(sent().isEmpty, "host must not send accepted guest text back to the guest")

        let hostB = ControlV2Clipboard(generation: 10, text: Array("host B".utf8))
        XCTAssertTrue(service.enqueueClipboard(hostB))
        _ = try service.service()
        let hostBFrame = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })
        XCTAssertEqual(try ControlV2Clipboard.parse(hostBFrame.payload), hostB)
        let guestAAfterHostB = ControlV2Clipboard(generation: 12, text: value.text)
        _ = try guestSends(.clipboardSet, seq: 43, guestAAfterHostB.encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt32(12)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertEqual(service.takeClipboardChange(), guestAAfterHostB,
                       "old guest echo marker is cleared by new host text")

        XCTAssertNotEqual(service.advertisedControlBits & AgentCapability.clipboard, 0)
        clock.advance(seconds: 31)
        _ = try service.service()
        XCTAssertEqual(service.advertisedControlBits, 0, "loss of the live agent clears the published capability snapshot")
    }

    func testHostClipboardQueueHasOneOutstandingAndCoalescesLatest() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        let first = ControlV2Clipboard(generation: 1, text: Array("one".utf8))
        let second = ControlV2Clipboard(generation: 2, text: Array("two".utf8))
        let latest = ControlV2Clipboard(generation: 3, text: Array("three".utf8))
        XCTAssertTrue(service.enqueueClipboard(first))
        channel.room = 5
        _ = try service.service()
        XCTAssertEqual(channel.toGuest.count, 5, "the writer may expose only a prefix of the clipboard frame")
        _ = try guestSends(.ping, seq: 38, le(UInt64(38)))
        XCTAssertEqual(channel.toGuest.count, 5, "a PONG cannot be interleaved into the partial frame")
        channel.room = nil
        _ = try service.service()
        let queuedFrames = sent()
        XCTAssertEqual(queuedFrames.map(\.type), [AgentFrameType.clipboardSet.rawValue, AgentFrameType.pong.rawValue])
        let firstFrame = try XCTUnwrap(queuedFrames.first { $0.type == AgentFrameType.clipboardSet.rawValue })
        XCTAssertEqual(try ControlV2Clipboard.parse(firstFrame.payload), first)

        let hostEcho = ControlV2Clipboard(generation: 77, text: first.text)
        _ = try guestSends(.clipboardSet, seq: 39, hostEcho.encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt32(77)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertNil(service.takeClipboardChange(), "host-origin echo is suppressed even with a different guest generation")

        XCTAssertTrue(service.enqueueClipboard(second))
        XCTAssertTrue(service.enqueueClipboard(latest))

        _ = try guestSends(.clipboardAck, seq: firstFrame.seq, le(UInt32(1)) + le(UInt16(0)) + le(UInt16(0)))
        let latestFrame = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })
        XCTAssertEqual(try ControlV2Clipboard.parse(latestFrame.payload), latest)
        XCTAssertEqual(service.counters.clipboardSetsSent, 2)
        XCTAssertEqual(service.counters.clipboardAcks, 1)
        XCTAssertEqual(service.counters.lastClipboardAckStatus, 0)
    }

    func testClipboardSetRetryReplaysAckAfterInterveningHostText() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        let guestA = ControlV2Clipboard(generation: 1, text: Array("guest A".utf8))
        _ = try guestSends(.clipboardSet, seq: 40, guestA.encoded())
        let originalAck = try XCTUnwrap(sent().first)
        XCTAssertEqual(originalAck.type, AgentFrameType.clipboardAck.rawValue)
        XCTAssertEqual(service.takeClipboardChange(), guestA)

        let hostB = ControlV2Clipboard(generation: 2, text: Array("host B".utf8))
        XCTAssertTrue(service.enqueueClipboard(hostB))
        _ = try service.service()
        XCTAssertEqual(try ControlV2Clipboard.parse(XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue }).payload), hostB)

        _ = try guestSends(.clipboardSet, seq: 40, guestA.encoded())
        XCTAssertEqual(sent(), [originalAck], "same-seq retry replays the exact ACK after host text supersedes guest A")
        XCTAssertNil(service.takeClipboardChange(), "retry must not republish guest A or overwrite host B")

        let newSequenceA = ControlV2Clipboard(generation: 3, text: guestA.text)
        _ = try guestSends(.clipboardSet, seq: 41, newSequenceA.encoded())
        XCTAssertEqual(sent().first?.payload, le(UInt32(3)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertEqual(service.takeClipboardChange(), newSequenceA,
                       "new-sequence A after B remains a distinct clipboard update")
    }

    func testClipboardAckFailureAndTimeoutAreAggregateOnly() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        let value = ControlV2Clipboard(generation: 1, text: Array("private".utf8))
        XCTAssertTrue(service.enqueueClipboard(value))
        _ = try service.service()
        let sentClipboard = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })
        _ = try guestSends(.clipboardAck, seq: sentClipboard.seq, le(UInt32(1)) + le(UInt16(4)) + le(UInt16(0)))
        _ = sent()
        XCTAssertEqual(service.counters.clipboardAckFailures, 1)
        XCTAssertEqual(service.counters.lastClipboardAckStatus, 4)
        XCTAssertFalse(String(describing: service.counters).contains("private"))

        let next = ControlV2Clipboard(generation: 2, text: Array("next".utf8))
        XCTAssertTrue(service.enqueueClipboard(next))
        _ = try service.service()
        _ = sent()
        clock.advance(seconds: 5.1)
        _ = try service.service()
        XCTAssertEqual(service.counters.clipboardTimeouts, 1)
    }

    func testClipboardRespectsNegotiatedGuestPayloadLimit() throws {
        service.configureClipboardSync(true)
        try hello(maxPayload: 1_024)
        _ = sent()
        XCTAssertEqual(service.maxClipboardTextBytes, 1_016)
        XCTAssertFalse(service.enqueueClipboard(ControlV2Clipboard(generation: 1, text: [UInt8](repeating: 0x41, count: 1_017))))
        let maximum = ControlV2Clipboard(generation: 2, text: [UInt8](repeating: 0x42, count: 1_016))
        XCTAssertTrue(service.enqueueClipboard(maximum))
        _ = try service.service()
        let frame = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })
        XCTAssertEqual(frame.payload.count, 1_024)
        XCTAssertEqual(try ControlV2Clipboard.parse(frame.payload), maximum)
    }

    func testNewHelloClearsClipboardSessionStateAndEchoMarkers() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        let guestValue = ControlV2Clipboard(generation: 1, text: Array("old guest".utf8))
        _ = try guestSends(.clipboardSet, seq: 40, guestValue.encoded())
        _ = sent()
        XCTAssertEqual(service.pendingClipboardChange, guestValue)

        let oldHost = ControlV2Clipboard(generation: 1, text: Array("old host".utf8))
        let queuedHost = ControlV2Clipboard(generation: 2, text: Array("queued host".utf8))
        XCTAssertTrue(service.enqueueClipboard(oldHost))
        _ = try service.service()
        _ = sent()
        XCTAssertTrue(service.enqueueClipboard(queuedHost))

        _ = try guestSends(.hello, seq: 2, helloPayload())
        let restartFrames = sent()
        XCTAssertFalse(restartFrames.contains { $0.type == AgentFrameType.clipboardSet.rawValue },
                       "unsent coalesced text from the old agent session is discarded")
        XCTAssertNil(service.pendingClipboardChange)
        _ = try guestSends(.clipboardSet, seq: 40, guestValue.encoded())
        XCTAssertEqual(service.takeClipboardChange(), guestValue,
                       "the new HELLO clears the prior request replay cache and echo marker")
    }

    func testClipboardReplyDeadlineFreezesWhilePaused() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        let value = ControlV2Clipboard(generation: 1, text: Array("pause deadline".utf8))
        XCTAssertTrue(service.enqueueClipboard(value))
        _ = try service.service()
        let frame = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })

        service.machinePaused()
        clock.advance(seconds: 10)
        _ = try service.service()
        XCTAssertEqual(service.counters.clipboardTimeouts, 0)
        service.machineResumed()
        _ = try service.service()
        _ = sent() // TIME_SYNC reason 2 is queued on resume.
        XCTAssertEqual(service.counters.clipboardTimeouts, 0)
        _ = try guestSends(.clipboardAck, seq: frame.seq, le(UInt32(1)) + le(UInt16(0)) + le(UInt16(0)))
        XCTAssertEqual(service.counters.clipboardTimeouts, 0)
        XCTAssertEqual(service.counters.clipboardAcks, 1)
    }

    func testMatchingAgentErrorEndsClipboardWaitImmediately() throws {
        service.configureClipboardSync(true)
        try hello()
        _ = sent()
        XCTAssertTrue(service.enqueueClipboard(ControlV2Clipboard(generation: 1, text: Array("error".utf8))))
        _ = try service.service()
        let frame = try XCTUnwrap(sent().first { $0.type == AgentFrameType.clipboardSet.rawValue })
        _ = try guestSends(.error, seq: frame.seq,
                           le(UInt16(3)) + le(AgentFrameType.clipboardSet.rawValue) + le(UInt32(4)))
        _ = sent()
        XCTAssertEqual(service.counters.clipboardAckFailures, 1)
        clock.advance(seconds: 6)
        _ = try service.service()
        XCTAssertEqual(service.counters.clipboardTimeouts, 0, "ERROR offending_type ends the matching clipboard wait")
    }

    func testClipboardAckStatusBoundsAndUnmatchedReplyLiveness() throws {
        try hello()
        _ = sent()
        for status: UInt16 in [0, 4] {
            _ = try guestSends(.clipboardAck, seq: UInt32(status) + 10,
                               le(UInt32(status) + 1) + le(status) + le(UInt16(0)))
            XCTAssertTrue(sent().isEmpty)
        }
        XCTAssertEqual(service.counters.unmatchedReplies, 2)
        clock.advance(seconds: 29)
        for status: UInt16 in [5, UInt16.max] {
            _ = try guestSends(.clipboardAck, seq: UInt32(status), le(UInt32(1)) + le(status) + le(UInt16(0)))
            let error = sent()
            XCTAssertEqual(error.first?.payload, le(UInt16(3)) + le(UInt16(AgentFrameType.clipboardAck.rawValue)) + le(UInt32(4)))
            XCTAssertEqual(service.counters.unmatchedReplies, 2)
        }
        clock.advance(seconds: 1.1)
        _ = try service.service()
        XCTAssertFalse(service.present, "invalid ACK status must not refresh the agent liveness timer")
    }

    func testFileOfferReplyStaticFieldsForUnmatchedReplies() throws {
        try hello()
        _ = sent()
        func payload(_ status: UInt16, _ chunkSize: UInt32, transferID: UInt64 = 7, reserved: UInt16 = 0) -> [UInt8] {
            le(transferID) + le(status) + le(reserved) + le(chunkSize)
        }
        for status: UInt16 in 0...6 {
            let chunkSize: UInt32 = status == 0 ? 16_384 : 0
            _ = try guestSends(.fileOfferReply, seq: UInt32(status) + 10, payload(status, chunkSize))
            XCTAssertTrue(sent().isEmpty)
        }
        XCTAssertEqual(service.counters.unmatchedReplies, 7)

        let invalidPayloads = [
            payload(7, 0), payload(0, 0), payload(0, 16_385), payload(1, 1),
            payload(2, 0, reserved: 1), payload(0, 1_024, transferID: 0),
        ]
        clock.advance(seconds: 29)
        for (index, bytes) in invalidPayloads.enumerated() {
            _ = try guestSends(.fileOfferReply, seq: UInt32(index) + 30, bytes)
            XCTAssertEqual(sent().first?.payload.readLE(UInt16.self, at: 0), AgentErrorCode.invalidPayload.rawValue)
            XCTAssertEqual(service.counters.unmatchedReplies, 7)
        }
        clock.advance(seconds: 1.1)
        _ = try service.service()
        XCTAssertFalse(service.present, "invalid reply fields must not refresh liveness")
    }

    func testFileOfferReplyChunkSizeUsesNegotiatedPayloadLimit() throws {
        _ = try guestSends(.hello, seq: 1, helloPayload(maxPayload: 1_024))
        _ = sent()
        // Protocol §5.6 permits at most min(16 384, negotiated max_payload - 20).
        _ = try guestSends(.fileOfferReply, seq: 2, le(UInt64(7)) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(1_004)))
        XCTAssertTrue(sent().isEmpty)
        _ = try guestSends(.fileOfferReply, seq: 3, le(UInt64(8)) + le(UInt16(0)) + le(UInt16(0)) + le(UInt32(1_005)))
        XCTAssertEqual(sent().first?.payload.readLE(UInt16.self, at: 0), AgentErrorCode.invalidPayload.rawValue)
        XCTAssertEqual(service.counters.unmatchedReplies, 1)
    }

    func testFileResultStaticFieldsAndFilenameSyntaxForUnmatchedReplies() throws {
        try hello()
        _ = sent()
        func payload(_ status: UInt16, _ name: [UInt8], transferID: UInt64 = 9, declaredLength: UInt16? = nil,
                     reserved: UInt32 = 0) -> [UInt8] {
            le(transferID) + le(status) + le(declaredLength ?? UInt16(name.count)) + le(reserved) + name
        }
        for name in ["report.txt", "имя.txt"] {
            _ = try guestSends(.fileResult, seq: 10, payload(0, Array(name.utf8)))
            XCTAssertTrue(sent().isEmpty)
        }
        for status: UInt16 in 1...5 {
            _ = try guestSends(.fileResult, seq: UInt32(status) + 20, payload(status, []))
            XCTAssertTrue(sent().isEmpty)
        }
        XCTAssertEqual(service.counters.unmatchedReplies, 7)

        var invalid = [payload(6, []), payload(1, [0x61]), payload(0, [0xC3, 0x28]),
                       payload(0, Array("a/b".utf8)), payload(0, Array("a\\b".utf8)),
                       payload(0, Array("a:b".utf8)), payload(0, Array("a\u{0001}b".utf8)),
                       payload(0, Array(".".utf8)), payload(0, Array("..".utf8)),
                       payload(0, Array("name.".utf8)), payload(0, Array("name ".utf8)),
                       payload(0, Array("ok".utf8), transferID: 0), payload(0, Array("ok".utf8), reserved: 1)]
        invalid.append(payload(0, Array("ok".utf8), declaredLength: 3))
        clock.advance(seconds: 29)
        for (index, bytes) in invalid.enumerated() {
            _ = try guestSends(.fileResult, seq: UInt32(index) + 40, bytes)
            XCTAssertEqual(sent().first?.payload.readLE(UInt16.self, at: 0), AgentErrorCode.invalidPayload.rawValue)
            XCTAssertEqual(service.counters.unmatchedReplies, 7)
        }
        clock.advance(seconds: 1.1)
        _ = try service.service()
        XCTAssertFalse(service.present, "invalid result fields must not refresh liveness")
    }

    // MARK: SHUTDOWN

    func testShutdownWithAckAndDone() throws {
        try hello()
        _ = sent()
        service.beginShutdown()
        let request = sent()
        XCTAssertEqual(request.map(\.type), [AgentFrameType.shutdownRequest.rawValue])
        XCTAssertEqual(request[0].payload, le(UInt32(90_000)) + le(UInt32(0)))
        XCTAssertEqual(try guestSends(.shutdownAck, seq: request[0].seq, le(UInt16(0)) + le(UInt16(0)) + le(UInt32(0))), [])
        // 40 s later the ACK is still valid; no retry is sent after an ACK.
        clock.advance(seconds: 40)
        XCTAssertEqual(try guestSends(.ping, seq: 9, le(UInt64(1))), [])
        XCTAssertFalse(sent().contains { $0.type == AgentFrameType.shutdownRequest.rawValue })
        // DONE with another seq is not the answer; with the request's seq it is.
        XCTAssertEqual(try guestSends(.shutdownDone, seq: request[0].seq &+ 100, le(UInt32(1)) + le(UInt32(0))), [])
        XCTAssertEqual(try guestSends(.shutdownDone, seq: request[0].seq, le(UInt32(1)) + le(UInt32(0))), [.done])
        XCTAssertFalse(service.shutdownInFlight)
    }

    func testShutdownWithoutAckIsRetriedTwiceThenTimesOut() throws {
        try hello()
        _ = sent()
        service.beginShutdown()
        let first = sent()
        for _ in 0..<2 {
            clock.advance(seconds: 5)
            _ = try guestSends(.ping, seq: 30, le(UInt64(0))) // keeps the agent present
            let again = sent().filter { $0.type == AgentFrameType.shutdownRequest.rawValue }
            XCTAssertEqual(again.map(\.seq), [first[0].seq], "a retry keeps the seq")
        }
        clock.advance(seconds: 5)
        XCTAssertEqual(try service.service(), [.timedOut])
        XCTAssertEqual(service.counters.shutdownRequestsSent, 3)
    }

    func testShutdownDoneTimeoutAndRefusalAndRestartOfTheAgent() throws {
        try hello()
        _ = sent()
        service.beginShutdown()
        var seq = sent()[0].seq
        _ = try guestSends(.shutdownAck, seq: seq, le(UInt16(0)) + le(UInt16(0)) + le(UInt32(0)))
        clock.advance(seconds: 90)
        XCTAssertEqual(try service.service(), [.timedOut])
        // 90 s of silence also made the agent absent: it says HELLO again.
        XCTAssertFalse(service.present)
        try hello()
        _ = sent()
        // Refusal: no privilege, with the OS code.
        service.beginShutdown()
        seq = sent().last!.seq
        XCTAssertEqual(try guestSends(.shutdownAck, seq: seq, le(UInt16(1)) + le(UInt16(0)) + le(UInt32(1314))),
                       [.refused(ackStatus: 1, osError: 1314)])
        // An ERROR for the request ends the wait as a refusal.
        service.beginShutdown()
        seq = sent().last!.seq
        XCTAssertEqual(try guestSends(.error, seq: seq, le(UInt16(8)) + le(UInt16(0x20)) + le(UInt32(0))),
                       [.refused(ackStatus: 0, osError: 8)])
        // A new HELLO during the wait: the request is not confirmed and is sent again to the new agent.
        service.beginShutdown()
        seq = sent().last!.seq
        _ = try guestSends(.shutdownAck, seq: seq, le(UInt16(0)) + le(UInt16(0)) + le(UInt32(0)))
        _ = try guestSends(.hello, seq: 1, helloPayload())
        let afterHello = sent()
        XCTAssertEqual(afterHello.filter { $0.type == AgentFrameType.shutdownRequest.rawValue }.map(\.seq), [seq])
        XCTAssertTrue(service.shutdownInFlight)
        service.cancelShutdown()
        XCTAssertFalse(service.shutdownInFlight)
    }

    func testAgentWithoutShutdownCapabilityAndAShortChannel() throws {
        try hello(bits: AgentCapability.clipboard)
        XCTAssertTrue(service.present)
        XCTAssertFalse(service.canShutdown)
        XCTAssertEqual(sent().map(\.type), [AgentFrameType.capabilities.rawValue], "no TIME_SYNC without TIME_SET")
        // A full channel loses bytes and counts them; the service does not fail.
        channel.room = 10
        _ = try guestSends(.ping, seq: 2, le(UInt64(1)))
        XCTAssertEqual(service.counters.bytesRefusedByChannel, 22)
    }

    // MARK: review of S11-22

    func testAnErrorMatchesARequestBySeqAndOffendingType() throws {
        try hello()
        let first = sent()
        let timeSync = first[1]
        // The first TIME_SYNC of the host and the CAPABILITIES answer share seq 1 (independent counters, section 3).
        XCTAssertEqual(timeSync.seq, 1)
        _ = try guestSends(.error, seq: 1, le(UInt16(3)) + le(UInt16(AgentFrameType.capabilities.rawValue)) + le(UInt32(0)))
        clock.advance(seconds: 5)
        _ = try guestSends(.ping, seq: 50, le(UInt64(0)))
        XCTAssertEqual(service.counters.timeSyncUnanswered, 1, "an ERROR about CAPABILITIES does not answer TIME_SYNC")
        service.beginShutdown()
        let seq = sent().last!.seq
        XCTAssertEqual(try guestSends(.error, seq: seq, le(UInt16(3)) + le(UInt16(AgentFrameType.pong.rawValue)) + le(UInt32(0))), [])
        XCTAssertTrue(service.shutdownInFlight)
        // An ERROR with another version gets no answer either.
        channel.fromGuest += AgentFrame(version: 2, rawType: AgentFrameType.error.rawValue, seq: 51, payload: [UInt8](repeating: 0, count: 8)).encoded()
        _ = try service.service()
        XCTAssertFalse(sent().contains { $0.type == AgentFrameType.error.rawValue })
        XCTAssertEqual(service.counters.unsupportedVersion, 1)
    }

    func testHelloAfterAbsenceResendsTheShutdownRequestAndNothingGoesToAnAbsentAgent() throws {
        try hello()
        _ = sent()
        service.beginShutdown()
        let seq = sent()[0].seq
        // 30 s of silence: the agent is absent; retries of SHUTDOWN_REQUEST stop (section 5.1).
        clock.advance(seconds: 31)
        _ = try service.service()
        XCTAssertFalse(service.present)
        _ = sent()
        clock.advance(seconds: 6)
        _ = try service.service()
        XCTAssertEqual(sent(), [])
        XCTAssertNotNil(service.nextDeadlineNs().map { $0 > clock.monotonicNs }, "no busy loop on a past deadline")
        XCTAssertGreaterThan(service.nextDeadlineNs()!, clock.monotonicNs)
        // The restarted agent says HELLO: the request goes to it again with the same seq.
        _ = try guestSends(.hello, seq: 1, helloPayload())
        XCTAssertEqual(sent().filter { $0.type == AgentFrameType.shutdownRequest.rawValue }.map(\.seq), [seq])
        XCTAssertEqual(try guestSends(.shutdownDone, seq: seq, le(UInt32(1)) + le(UInt32(0))), [.done])
    }

    func testPayloadTooLargeAndTheReceiveLimitBeforeAndAfterHello() throws {
        // Before HELLO the limit is 1 024.
        _ = try guestSends(.clipboardSet, seq: 3, le(UInt32(1)) + le(UInt32(1_100)) + [UInt8](repeating: 0x41, count: 1_100))
        var error = sent()
        XCTAssertEqual(error.map(\.seq), [3])
        XCTAssertEqual(error[0].payload, le(UInt16(4)) + le(UInt16(0x30)) + le(UInt32(1_024)))
        try hello()
        _ = sent()
        // After CAPABILITIES 61 440 is accepted.
        _ = try guestSends(.clipboardSet, seq: 4, le(UInt32(1)) + le(UInt32(1_100)) + [UInt8](repeating: 0x41, count: 1_100))
        XCTAssertEqual(sent().first?.type, AgentFrameType.clipboardAck.rawValue)
        // Absence brings the limit back to 1 024.
        clock.advance(seconds: 31)
        _ = try service.service()
        _ = sent()
        _ = try guestSends(.clipboardSet, seq: 5, le(UInt32(1)) + le(UInt32(1_100)) + [UInt8](repeating: 0x41, count: 1_100))
        error = sent()
        XCTAssertEqual(error.first?.payload, le(UInt16(4)) + le(UInt16(0x30)) + le(UInt32(1_024)))
    }

    func testAPauseDoesNotRunOutTheByteTimeout() throws {
        try hello()
        _ = sent()
        let frame = AgentFrame(type: .ping, seq: 60, payload: le(UInt64(60))).encoded()
        channel.fromGuest += frame[..<20]
        _ = try service.service()
        clock.advance(seconds: 1)
        service.machinePaused()
        clock.advance(seconds: 10)
        service.machineResumed()
        _ = sent()
        // 1 s of T_BYTE was used before the pause; the rest of the frame within the remaining second completes it.
        clock.advance(seconds: 0.5)
        channel.fromGuest += frame[20...]
        _ = try service.service()
        XCTAssertEqual(sent().filter { $0.type == AgentFrameType.pong.rawValue }.map(\.seq), [60])
        XCTAssertEqual(service.streamCounters.byteTimeouts, 0)
    }

    func testAChannelFailureDuringAShutdownRequestIsThrownByTheNextService() throws {
        final class FailingChannel: AgentByteChannel {
            var fail = false
            func readFromGuest(maxCount: Int) throws -> [UInt8] { [] }
            func writeToGuest(_ bytes: [UInt8]) throws -> Int {
                if fail { throw AgentChannelABIError(function: "write", status: 4) }
                return bytes.count
            }
        }
        let failing = FailingChannel()
        let local = AgentService(channel: failing, clock: clock)
        local.machineStarted()
        failing.fail = true
        local.beginShutdown()
        XCTAssertThrowsError(try local.service())
        XCTAssertNoThrow(try local.service(), "the error is reported once")
    }
}
