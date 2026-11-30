import Foundation
import IOSurface
import XCTest
@testable import ODShared

final class IOSurfaceFrameReceiverTests: XCTestCase {
    private func setup(lockRead: @escaping (IOSurface) -> Bool = { $0.lock(options: .readOnly, seed: nil) == 0 },
                       unlockRead: @escaping (IOSurface) -> Bool = { $0.unlock(options: .readOnly, seed: nil) == 0 },
                       failure: @escaping () -> Void = {}) throws -> (IOSurfaceFrameReceiver, IOSurfaceFrameWire.Descriptor) {
        let run = UUID(), pool = UUID()
        let identity = try XCTUnwrap(IOSurfaceFrameWire.Identity(runUUID: run, epoch: 1, poolUUID: pool))
        let descriptor = try XCTUnwrap(IOSurfaceFrameWire.Descriptor(identity: identity, modeEpoch: 1))
        func surface() throws -> IOSurface {
            try XCTUnwrap(IOSurface(properties: [.width: 640, .height: 480, .bytesPerElement: 4,
                                                  .bytesPerRow: 2560, .pixelFormat: 0x42475241]))
        }
        let receiver = IOSurfaceFrameReceiver(run: run, epoch: 1, lockRead: lockRead, unlockRead: unlockRead, onFailure: failure)
        var reply: Data?
        receiver.install(descriptor.encode(), surfaces: [try surface(), try surface()]) { reply = $0 }
        XCTAssertTrue(IOSurfaceFrameWire.isSuccessReply(try XCTUnwrap(reply), to: descriptor.encode()))
        return (receiver, descriptor)
    }
    func testReleaseAndCloseAreSerialized() throws {
        let (receiver, descriptor) = try setup()
        let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: 1,
                                                           slot: 0, generation: 2, lease: 1))
        let replyEntered = DispatchSemaphore(value: 0), allowReply = DispatchSemaphore(value: 0)
        let releaseDone = DispatchSemaphore(value: 0), closeDone = DispatchSemaphore(value: 0)
        receiver.present(token.encode()) { reply in
            XCTAssertTrue(IOSurfaceFrameWire.isSuccessReply(reply, to: token.encode()))
            replyEntered.signal(); _ = allowReply.wait(timeout: .now() + 2)
        }
        DispatchQueue.global().async { XCTAssertTrue(receiver.release(slot: 0)); releaseDone.signal() }
        XCTAssertEqual(replyEntered.wait(timeout: .now() + 2), .success)
        DispatchQueue.global().async { receiver.close(); closeDone.signal() }
        XCTAssertEqual(closeDone.wait(timeout: .now() + 0.1), .timedOut)
        allowReply.signal()
        XCTAssertEqual(releaseDone.wait(timeout: .now() + 2), .success)
        XCTAssertEqual(closeDone.wait(timeout: .now() + 2), .success)
        XCTAssertFalse(receiver.release(slot: 0))
    }
    func testExpiredPendingNeverGetsSuccess() throws {
        let failed = DispatchSemaphore(value: 0), replied = DispatchSemaphore(value: 0)
        let (receiver, descriptor) = try setup(failure: { failed.signal() })
        let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: 1,
                                                           slot: 0, generation: 2, lease: 1))
        receiver.present(token.encode()) { _ in replied.signal() }
        XCTAssertEqual(failed.wait(timeout: .now() + 7), .success)
        XCTAssertFalse(receiver.release(slot: 0))
        XCTAssertEqual(replied.wait(timeout: .now() + 0.1), .timedOut)
        receiver.close()
    }
    func testDuplicateOrWrongSizeSurfaceFailsClosed() throws {
        for duplicate in [true, false] {
            let run = UUID()
            let identity = try XCTUnwrap(IOSurfaceFrameWire.Identity(runUUID: run, epoch: 1, poolUUID: UUID()))
            let descriptor = try XCTUnwrap(IOSurfaceFrameWire.Descriptor(identity: identity, modeEpoch: 1))
            let a = try XCTUnwrap(IOSurface(properties: [.width: 640, .height: 480, .bytesPerElement: 4,
                                                         .bytesPerRow: 2560, .pixelFormat: 0x42475241]))
            let bad = duplicate ? a : try XCTUnwrap(IOSurface(properties: [.width: 64, .height: 64,
                .bytesPerElement: 4, .bytesPerRow: 256, .pixelFormat: 0x42475241]))
            var failed = 0, replies = 0
            let receiver = IOSurfaceFrameReceiver(run: run, epoch: 1) { failed += 1 }
            receiver.install(descriptor.encode(), surfaces: [a, bad]) { _ in replies += 1 }
            XCTAssertEqual(failed, 1); XCTAssertEqual(replies, 0)
            receiver.install(descriptor.encode(), surfaces: [a, bad]) { _ in replies += 1 }
            XCTAssertEqual(replies, 0)
            receiver.close()
        }
    }
    func testReadLockAndUnlockFailuresNeverRelease() throws {
        for failLock in [true, false] {
            var failures = 0, replies = 0
            let (receiver, descriptor) = try setup(lockRead: { surface in
                failLock ? false : surface.lock(options: .readOnly, seed: nil) == 0
            }, unlockRead: { surface in
                _ = surface.unlock(options: .readOnly, seed: nil); return false
            }, failure: { failures += 1 })
            let token = try XCTUnwrap(IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: 1,
                                                               slot: 0, generation: 2, lease: 1))
            receiver.present(token.encode()) { _ in replies += 1 }
            XCTAssertEqual(failures, 1); XCTAssertEqual(replies, 0); XCTAssertFalse(receiver.release(slot: 0))
            receiver.close()
        }
    }
}
