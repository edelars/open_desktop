import Combine
import Darwin
import Foundation
import XCTest
@testable import OpenDesktop

final class USBStorageTests: XCTestCase {
    func testPhysicalFilterRejectsAmbiguity() {
        let allow = USBPhysicalDiscovery.accepts(whole: true, internalDisk: false, transport: "USB", content: "GUID_partition_scheme", sector: 512, size: 4096)
        XCTAssertTrue(allow)
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: true, internalDisk: nil, transport: "USB", content: nil, sector: 512, size: 4096))
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: false, internalDisk: false, transport: "USB", content: nil, sector: 512, size: 4096))
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: true, internalDisk: true, transport: "USB", content: nil, sector: 512, size: 4096))
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: true, internalDisk: false, transport: "SATA", content: nil, sector: 512, size: 4096))
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: true, internalDisk: false, transport: "USB", content: "Apple_APFS", sector: 512, size: 4096))
        XCTAssertFalse(USBPhysicalDiscovery.accepts(whole: true, internalDisk: false, transport: "USB", content: nil, sector: 2048, size: 4096))
    }

    func testRollbackOnlyReturnsOriginallyMountedIdenticalVolumes() {
        let original = [USBVolumeSnapshot(bsd: "disk2s1", registryID: 42, mounted: true),
                        USBVolumeSnapshot(bsd: "disk2s2", registryID: 43, mounted: false)]
        let current = [USBVolumeSnapshot(bsd: "disk2s1", registryID: 42, mounted: false),
                       USBVolumeSnapshot(bsd: "disk2s2", registryID: 43, mounted: false)]
        XCTAssertEqual(USBPhysicalDiscovery.rollbackIDs(original: original, current: current), [42])
        XCTAssertNil(USBPhysicalDiscovery.rollbackIDs(original: original,
            current: [USBVolumeSnapshot(bsd: "disk2s1", registryID: 99, mounted: false)]), "reused BSD name must not be mounted")
        XCTAssertNil(USBPhysicalDiscovery.rollbackIDs(original: original, current: []))
    }

    func testImageIdentityUsingTemporaryFile() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let path = directory.appendingPathComponent("disk.raw")
        var image = [UInt8](repeating: 0, count: 4096)
        image[510] = 0x55; image[511] = 0xaa
        image[450] = 0x0b; image[454] = 1; image[458] = 7
        try Data(image).write(to: path)
        let identity = try XCTUnwrap(USBImageIdentity.read(path))
        let fd = open(path.path, O_RDONLY | O_CLOEXEC)
        XCTAssertGreaterThanOrEqual(fd, 0)
        defer { close(fd) }
        var opened = stat()
        XCTAssertEqual(fstat(fd, &opened), 0)
        XCTAssertTrue(USBImageIdentity.matches(opened, identity))
        let link = directory.appendingPathComponent("link.raw")
        try FileManager.default.linkItem(at: path, to: link)
        XCTAssertNil(USBImageIdentity.read(path), "hard-linked images are refused")
    }

    func testStreamReadyIsFramedAndWritableDetachIsForbidden() throws {
        var sockets: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        defer { close(sockets[1]) }
        let channel = USBStorageChannel(fd: sockets[0])
        let ready = expectation(description: "partial ready frame")
        let attached = expectation(description: "attached")
        let detached = expectation(description: "guest eject")
        var sawAttached = false
        let subscription = channel.$state.sink { state in
            if state == .ready && !sawAttached { ready.fulfill() }
            if state == .attached { sawAttached = true; attached.fulfill() }
            if state == .ready && sawAttached { detached.fulfill() }
        }
        defer { subscription.cancel() }
        let bootID: UInt64 = 0x1234_5678_9abc_0000
        let frame = USBStorageChannel.message(opcode: 0x80, sector: 0, token: bootID)
        _ = frame.withUnsafeBytes { write(sockets[1], $0.baseAddress!, 5) }
        _ = frame.withUnsafeBytes { write(sockets[1], $0.baseAddress!.advanced(by: 5), 11) }
        wait(for: [ready], timeout: 3)
        let tmp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data(repeating: 0, count: 512).write(to: tmp)
        defer { try? FileManager.default.removeItem(at: tmp) }
        let fd = open(tmp.path, O_RDWR | O_CLOEXEC)
        let generation = try XCTUnwrap(channel.bootGeneration)
        XCTAssertTrue(channel.attach(fd: fd, name: "fixture", sector: 512, generation: generation, writable: true))
        var data = [UInt8](repeating: 0, count: 16)
        var control = [UInt8](repeating: 0, count: 32)
        let received = data.withUnsafeMutableBytes { bytes in
            control.withUnsafeMutableBytes { ancillary in
                var iov = iovec(iov_base: bytes.baseAddress, iov_len: bytes.count)
                return withUnsafeMutablePointer(to: &iov) { pointer in
                    var message = msghdr(); message.msg_iov = pointer; message.msg_iovlen = 1
                    message.msg_control = ancillary.baseAddress; message.msg_controllen = socklen_t(ancillary.count)
                    return recvmsg(sockets[1], &message, 0)
                }
            }
        }
        XCTAssertEqual(received, 16)
        XCTAssertEqual(data[5], 3)
        let receivedFD = control.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: 12, as: Int32.self) }
        close(receivedFD)
        let token = data[8..<16].enumerated().reduce(UInt64(0)) { $0 | (UInt64($1.element) << ($1.offset * 8)) }
        XCTAssertEqual(token, bootID | 1)
        let ack = USBStorageChannel.message(opcode: 0x81, sector: 0, token: token)
        _ = ack.withUnsafeBytes { write(sockets[1], $0.baseAddress!, $0.count) }
        wait(for: [attached], timeout: 3)
        channel.detach()
        XCTAssertEqual(channel.state, .attached, "writable media require guest eject")
        let eject = USBStorageChannel.message(opcode: 0x82, sector: 0, token: token)
        _ = eject.withUnsafeBytes { write(sockets[1], $0.baseAddress!, $0.count) }
        wait(for: [detached], timeout: 3)
    }
    func testRestartInvalidatesPendingAttachment() throws {
        var sockets: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        defer { close(sockets[1]) }
        let channel = USBStorageChannel(fd: sockets[0])
        let first = expectation(description: "first boot")
        let second = expectation(description: "second boot")
        var firstGeneration: UUID?
        let subscription = channel.$bootGeneration.sink { generation in
            guard let generation else { return }
            if firstGeneration == nil { firstGeneration = generation; first.fulfill() }
            else if generation != firstGeneration { second.fulfill() }
        }
        defer { subscription.cancel() }
        func ready(_ id: UInt64) {
            let data = USBStorageChannel.message(opcode: 0x80, sector: 0, token: id)
            _ = data.withUnsafeBytes { write(sockets[1], $0.baseAddress!, $0.count) }
        }
        ready(0x1111_2222_3333_0000)
        wait(for: [first], timeout: 3)
        let stale = try XCTUnwrap(firstGeneration)
        XCTAssertTrue(channel.reserveAcquisition(generation: stale))
        XCTAssertFalse(channel.reserveAcquisition(generation: stale), "a reopened sheet cannot start another claim")
        XCTAssertFalse(channel.canCommitAcquisition(generation: stale, isRunning: false, isCurrentChannel: true), "stop refuses the pending claim")
        XCTAssertFalse(channel.canCommitAcquisition(generation: stale, isRunning: true, isCurrentChannel: false))
        ready(0x4444_5555_6666_0000)
        wait(for: [second], timeout: 3)
        XCTAssertFalse(channel.canCommitAcquisition(generation: stale, isRunning: true, isCurrentChannel: true))
        channel.endAcquisition() // a fake delayed claim/rollback completed
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try Data(repeating: 0, count: 512).write(to: path)
        defer { try? FileManager.default.removeItem(at: path) }
        let descriptor = open(path.path, O_RDWR | O_CLOEXEC)
        var released = false
        XCTAssertFalse(channel.attach(fd: descriptor, name: "stale", sector: 512, generation: stale,
                                      writable: true, onRelease: { _ in released = true }))
        XCTAssertTrue(released)
        XCTAssertEqual(fcntl(descriptor, F_GETFD), -1)
        var byte: UInt8 = 0
        XCTAssertEqual(recv(sockets[1], &byte, 1, MSG_DONTWAIT), -1, "stale operation must not send a descriptor")
        XCTAssertTrue(errno == EAGAIN || errno == EWOULDBLOCK)
    }

}
