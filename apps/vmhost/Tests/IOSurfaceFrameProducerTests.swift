import Foundation
import IOSurface
import ODHostABI
import ODShared
import XCTest
@testable import od_vmhost

private final class FrameRPCStub: NSObject, IOSurfaceDirectRPC {
    var presents = 0
    func challenge(_ nonce: Data, reply: @escaping (Data?, Data?) -> Void) { reply(nil, nil) }
    func authenticate(_ mac: Data, reply: @escaping (Bool) -> Void) { reply(false) }
    func ping(_ reply: @escaping (Bool) -> Void) { reply(false) }
    func offerSurface(_ surfaces: [IOSurface], generation: Int, reply: @escaping (Bool) -> Void) { reply(false) }
    func releaseSurface(reply: @escaping ([IOSurface]) -> Void) { reply([]) }
    func finishSurface(reply: @escaping (Bool) -> Void) { reply(false) }
    func installPool(_ descriptor: Data, surfaces: [IOSurface], reply: @escaping (Data) -> Void) {
        reply(IOSurfaceFrameWire.successReply(to: descriptor) ?? Data())
    }
    func present(_ token: Data, reply: @escaping (Data) -> Void) { presents += 1 }
    func closePool(_ identity: Data, reply: @escaping (Data) -> Void) { reply(Data()) }
}

final class IOSurfaceFrameProducerTests: XCTestCase {
    private func record() -> IOSurfaceRelayRecord {
        let peer = IOSurfacePeerIdentity(pid: 1, euid: 501, asid: 1, cdhash: Data(repeating: 1, count: 20))
        return IOSurfaceRelayRecord(service: "dev.opendesk.s10-17.test", run: UUID().uuidString, epoch: 1,
                                    capability: Data(repeating: 2, count: 32), app: peer, broker: peer,
                                    deadline: DispatchTime.now().uptimeNanoseconds + 10_000_000_000)
    }
    func testFailedOwnerReadClosesWithoutPresent() throws {
        let rpc = FrameRPCStub()
        let producer = try XCTUnwrap(IOSurfaceFrameProducer(record: record(), remote: rpc, isAlive: { true }))
        defer { producer.shutdown() }
        XCTAssertTrue(producer.install())
        XCTAssertNil(producer.publish { _, _, _ in OD_DISPLAY_STATUS_INTERNAL_ERROR.rawValue })
        XCTAssertTrue(producer.state.closed); XCTAssertEqual(producer.reads, 1); XCTAssertEqual(rpc.presents, 0)
        XCTAssertNil(producer.publish { _, _, _ in XCTFail("closed producer read"); return 0 })
        XCTAssertEqual(producer.reads, 1)
    }
    func testAllocationAndLockFailuresNeverPresent() throws {
        let rpc = FrameRPCStub()
        XCTAssertNil(IOSurfaceFrameProducer(record: record(), remote: rpc, isAlive: { true }, createSurface: { nil }))
        let producer = try XCTUnwrap(IOSurfaceFrameProducer(record: record(), remote: rpc, isAlive: { true },
                                                             lockSurface: { _ in false }))
        defer { producer.shutdown() }
        XCTAssertTrue(producer.install())
        XCTAssertNil(producer.publish { _, _, _ in XCTFail("read after lock failure"); return 0 })
        XCTAssertTrue(producer.state.closed); XCTAssertEqual(producer.reads, 0); XCTAssertEqual(rpc.presents, 0)
    }
    func testUnlockFailureClosesWithoutPresent() throws {
        let rpc = FrameRPCStub()
        let producer = try XCTUnwrap(IOSurfaceFrameProducer(record: record(), remote: rpc, isAlive: { true },
            unlockSurface: { surface in _ = surface.unlock(options: [], seed: nil); return false }))
        defer { producer.shutdown() }
        XCTAssertTrue(producer.install())
        XCTAssertNil(producer.publish { _, _, _ in OD_DISPLAY_STATUS_OK.rawValue })
        XCTAssertTrue(producer.state.closed); XCTAssertEqual(producer.reads, 1); XCTAssertEqual(rpc.presents, 0)
    }
}
