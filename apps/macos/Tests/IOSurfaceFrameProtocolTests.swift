import Foundation
import XCTest
@testable import ODShared

final class IOSurfaceFrameProtocolTests: XCTestCase {
    private func descriptor(_ pool: UInt8 = 2) throws -> IOSurfaceFrameWire.Descriptor {
        let identity = try XCTUnwrap(IOSurfaceFrameWire.Identity(run: Data(repeating: 1, count: 16), epoch: 7,
                                                                  pool: Data(repeating: pool, count: 16)))
        return try XCTUnwrap(IOSurfaceFrameWire.Descriptor(identity: identity, modeEpoch: 1))
    }
    func testStrictRecordsAndExactReply() throws {
        let descriptor = try descriptor(), encoded = descriptor.encode()
        XCTAssertEqual(encoded.count, 80)
        XCTAssertEqual(IOSurfaceFrameWire.Descriptor.decode(encoded), descriptor)
        let shifted = (Data([0xff]) + encoded).dropFirst()
        XCTAssertEqual(IOSurfaceFrameWire.Descriptor.decode(shifted), descriptor)
        var malformed = encoded; malformed[7] = 1
        XCTAssertNil(IOSurfaceFrameWire.Descriptor.decode(malformed))
        malformed = encoded; malformed[67] = 1
        XCTAssertNil(IOSurfaceFrameWire.Descriptor.decode(malformed))
        XCTAssertNil(IOSurfaceFrameWire.successReply(to: malformed))
        XCTAssertNil(IOSurfaceFrameWire.Descriptor.decode(encoded.dropLast()))
        XCTAssertNil(IOSurfaceFrameWire.successReply(to: encoded.dropLast()))
        let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: 1,
                                                           slot: 1, generation: 3, lease: 2))
        XCTAssertEqual(IOSurfaceFrameWire.Token.decode(token.encode()), token)
        let shiftedToken = (Data([0xff]) + token.encode()).dropFirst()
        XCTAssertEqual(IOSurfaceFrameWire.Token.decode(shiftedToken), token)
        XCTAssertEqual(IOSurfaceFrameWire.successReply(to: shiftedToken), IOSurfaceFrameWire.successReply(to: token.encode()))
        let reply = try XCTUnwrap(IOSurfaceFrameWire.successReply(to: token.encode()))
        XCTAssertEqual(reply.count, 88)
        XCTAssertTrue(IOSurfaceFrameWire.isSuccessReply(reply, to: token.encode()))
        var changed = reply; changed[79] ^= 1
        XCTAssertFalse(IOSurfaceFrameWire.isSuccessReply(changed, to: token.encode()))
        changed = reply; changed[83] = 1
        XCTAssertFalse(IOSurfaceFrameWire.isSuccessReply(changed, to: token.encode()))
        let close = IOSurfaceFrameWire.closeRequest(descriptor.identity)
        XCTAssertEqual(close.count, 48)
        XCTAssertEqual(IOSurfaceFrameWire.decodeClose(close), descriptor.identity)
        XCTAssertEqual(IOSurfaceFrameWire.successReply(to: close)?.count, 56)
    }
    func testTwoLeasesRequireExactReleaseAndTerminalClose() throws {
        let descriptor = try descriptor()
        var producer = IOSurfaceFrameProducerState(descriptor: descriptor)
        var consumer = IOSurfaceFrameConsumerState(descriptor: descriptor)
        let first = try XCTUnwrap(producer.beginWrite())
        let one = try XCTUnwrap(producer.publish(slot: first, generation: 2, modeEpoch: 1))
        XCTAssertTrue(consumer.accept(one))
        let second = try XCTUnwrap(producer.beginWrite())
        let two = try XCTUnwrap(producer.publish(slot: second, generation: 3, modeEpoch: 1))
        XCTAssertTrue(consumer.accept(two))
        XCTAssertNil(producer.beginWrite())
        XCTAssertTrue(consumer.finish(one)); XCTAssertTrue(producer.release(one))
        XCTAssertEqual(producer.beginWrite(), first)
        let three = try XCTUnwrap(producer.publish(slot: first, generation: 4, modeEpoch: 1))
        XCTAssertTrue(consumer.accept(three))
        XCTAssertFalse(producer.release(one)); XCTAssertTrue(producer.closed)
        XCTAssertFalse(producer.release(two)); XCTAssertNil(producer.beginWrite())
        consumer.close(); XCTAssertFalse(consumer.finish(three))
    }
    func testForeignAndDuplicateTokensFailClosed() throws {
        let local = try descriptor(), foreign = try descriptor(3)
        let alien = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: foreign.identity, modeEpoch: 1,
                                                           slot: 0, generation: 2, lease: 1))
        var consumer = IOSurfaceFrameConsumerState(descriptor: local)
        XCTAssertFalse(consumer.accept(alien)); XCTAssertTrue(consumer.closed)
        consumer = IOSurfaceFrameConsumerState(descriptor: local)
        let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: local.identity, modeEpoch: 1,
                                                           slot: 0, generation: 2, lease: 1))
        XCTAssertTrue(consumer.accept(token)); XCTAssertFalse(consumer.accept(token)); XCTAssertTrue(consumer.closed)
    }
    func testMalformedRecordsNeverGetSuccessReply() throws {
        let descriptor = try descriptor()
        let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: 1,
                                                           slot: 0, generation: 2, lease: 1))
        for offset in [0, 5, 6, 7, 23, 31, 47, 55, 59, 63, 71, 79] {
            var data = token.encode()
            switch offset {
            case 23: data.replaceSubrange(8..<24, with: repeatElement(0, count: 16))
            case 31: data.replaceSubrange(24..<32, with: repeatElement(0, count: 8))
            case 47: data.replaceSubrange(32..<48, with: repeatElement(0, count: 16))
            case 55: data.replaceSubrange(48..<56, with: repeatElement(0, count: 8))
            case 59: data[59] = 1
            case 63: data[63] = 2
            case 71: data.replaceSubrange(64..<72, with: repeatElement(0, count: 8))
            case 79: data.replaceSubrange(72..<80, with: repeatElement(0, count: 8))
            default: data[offset] ^= 0xff
            }
            XCTAssertNil(IOSurfaceFrameWire.Token.decode(data), "offset \(offset)")
            XCTAssertNil(IOSurfaceFrameWire.successReply(to: data), "offset \(offset)")
        }
        XCTAssertNil(IOSurfaceFrameWire.successReply(to: token.encode() + Data([0])))
    }
    func testMismatchedReleasesDoNotFreeSlots() throws {
        let local = try descriptor(), foreign = try descriptor(3)
        for variant in 0..<6 {
            var p = IOSurfaceFrameProducerState(descriptor: local)
            let slot = try XCTUnwrap(p.beginWrite())
            let token = try XCTUnwrap(p.publish(slot: slot, generation: 2, modeEpoch: 1))
            let mismatch = try XCTUnwrap(IOSurfaceFrameWire.Token(
                identity: variant == 0 ? foreign.identity : local.identity,
                modeEpoch: variant == 1 ? 2 : 1, slot: variant == 2 ? 1 : 0,
                generation: variant == 3 ? 3 : 2, lease: variant == 4 ? 2 : 1))
            if variant == 5 { XCTAssertTrue(p.release(token)); XCTAssertFalse(p.release(token)) }
            else { XCTAssertFalse(p.release(mismatch)); XCTAssertEqual(p.slots[slot], .leased(token)) }
            XCTAssertTrue(p.closed); XCTAssertNil(p.beginWrite())
        }
    }
    func testOrderingAndInvalidPublishAreTerminal() throws {
        let d = try descriptor()
        var p = IOSurfaceFrameProducerState(descriptor: d)
        XCTAssertNil(p.publish(slot: 0, generation: 2, modeEpoch: 1)); XCTAssertTrue(p.closed)
        p = IOSurfaceFrameProducerState(descriptor: d)
        let slot = try XCTUnwrap(p.beginWrite())
        let first = try XCTUnwrap(p.publish(slot: slot, generation: 2, modeEpoch: 1))
        XCTAssertTrue(p.release(first)); XCTAssertEqual(p.beginWrite(), slot)
        XCTAssertNil(p.publish(slot: slot, generation: 2, modeEpoch: 1)); XCTAssertTrue(p.closed)
        let one = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: d.identity, modeEpoch: 1, slot: 0, generation: 2, lease: 2))
        let oldGen = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: d.identity, modeEpoch: 1, slot: 1, generation: 2, lease: 3))
        let oldLease = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: d.identity, modeEpoch: 1, slot: 1, generation: 3, lease: 2))
        for invalid in [oldGen, oldLease] {
            var c = IOSurfaceFrameConsumerState(descriptor: d)
            XCTAssertTrue(c.accept(one)); XCTAssertTrue(c.finish(one))
            XCTAssertFalse(c.accept(invalid)); XCTAssertTrue(c.closed)
            XCTAssertFalse(c.finish(one)); XCTAssertFalse(c.accept(one))
        }
    }
    func testFrameMethodsRejectUnauthenticatedAndNonTestCalls() throws {
        let key = Data(repeating: 7, count: 32), nonce = Data(repeating: 3, count: 32), run = UUID().uuidString
        var failures = 0
        let service = IOSurfaceDirectService(capability: key, run: run, epoch: 1,
            deadline: DispatchTime.now().uptimeNanoseconds + 5_000_000_000, onPoolFailure: { failures += 1 })
        service.installPool(Data(), surfaces: []) { XCTAssertTrue($0.isEmpty) }
        XCTAssertEqual(failures, 1)
        service.challenge(nonce) { XCTAssertNil($0); XCTAssertNil($1) }
        let nonTest = IOSurfaceDirectService(capability: key, run: run, epoch: 1,
            deadline: DispatchTime.now().uptimeNanoseconds + 5_000_000_000, onPoolFailure: { failures += 1 })
        var appNonce: Data?
        nonTest.challenge(nonce) { appNonce = $0; XCTAssertNotNil($1) }
        let mac = try XCTUnwrap(IOSurfaceAuth.sign(capability: key, role: "helper", run: run, epoch: 1,
                                                  helperNonce: nonce, appNonce: try XCTUnwrap(appNonce)))
        nonTest.authenticate(mac) { XCTAssertTrue($0) }
        nonTest.present(Data()) { XCTAssertTrue($0.isEmpty) }
        XCTAssertEqual(failures, 2)
        nonTest.ping { XCTAssertFalse($0) }
    }
}
