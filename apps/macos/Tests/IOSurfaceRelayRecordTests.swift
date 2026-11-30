import Darwin
import Foundation
import XCTest
@testable import ODShared

final class IOSurfaceRelayRecordTests: XCTestCase {
    func testTruncatedRecordIsRejectedOnEOF() throws {
        var sockets: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        defer { close(sockets[0]); close(sockets[1]) }
        let bytes: [UInt8] = [0, 8, 123]
        _ = bytes.withUnsafeBytes { write(sockets[0], $0.baseAddress, $0.count) }
        shutdown(sockets[0], SHUT_WR)
        XCTAssertNil(IOSurfaceRelayRecord.receive(from: sockets[1]))
    }

    func testSlowRecordHasOneOverallDeadline() throws {
        var sockets: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        defer { close(sockets[0]); close(sockets[1]) }
        var one: Int32 = 1
        _ = setsockopt(sockets[0], SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        let peer = IOSurfacePeerIdentity(pid: 1, euid: 1, asid: 1, cdhash: Data(repeating: 1, count: 20))
        let record = IOSurfaceRelayRecord(service: "dev.opendesk.s10-17.501.test", run: UUID().uuidString, epoch: 1,
                                           capability: Data(repeating: 2, count: 32), app: peer, broker: peer,
                                           deadline: DispatchTime.now().uptimeNanoseconds + 30_000_000_000)
        let data = try JSONEncoder().encode(record)
        let packet = [UInt8(data.count >> 8), UInt8(data.count & 255)] + data
        let split = packet.count - 7
        let writer = DispatchGroup(); writer.enter()
        let stop = DispatchSemaphore(value: 0)
        let writeFD = sockets[0]
        DispatchQueue.global().async {
            defer { writer.leave() }
            _ = packet.prefix(split).withUnsafeBytes { write(writeFD, $0.baseAddress, $0.count) }
            for byte in packet.suffix(7) {
                if stop.wait(timeout: .now() + 1.1) == .success { return }
                var b = byte
                if write(writeFD, &b, 1) != 1 { return }
            }
        }
        let start = DispatchTime.now().uptimeNanoseconds
        XCTAssertNil(IOSurfaceRelayRecord.receive(from: sockets[1]))
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000_000
        XCTAssertGreaterThan(elapsed, 4.5)
        XCTAssertLessThan(elapsed, 6.2)
        stop.signal()
        XCTAssertEqual(writer.wait(timeout: .now() + 2), .success)
    }
}
