import Darwin
import XCTest
@testable import ODShared

final class DisplayModeRequestTests: XCTestCase {
    func testODMRV1EncodingAndValidation() throws {
        let request = try XCTUnwrap(DisplayModeRequest(width: 1920, height: 1080))
        let expected: [UInt8] = [0x4f, 0x44, 0x4d, 0x52, 1, 0, 0, 0,
                                 0x80, 0x07, 0, 0, 0x38, 0x04, 0, 0]
        XCTAssertEqual(DisplayModeRequest.byteCount, 16)
        XCTAssertEqual(request.bytes, expected)
        XCTAssertEqual(DisplayModeRequest(bytes: expected), request)
        XCTAssertNil(DisplayModeRequest(width: 0, height: 1080))
        XCTAssertNil(DisplayModeRequest(width: 4097, height: 1080))
        XCTAssertNil(DisplayModeRequest(width: 1920, height: 2305))
        XCTAssertNil(DisplayModeRequest(bytes: Array(expected.dropLast())))
        var invalid = expected
        invalid[6] = 1
        XCTAssertNil(DisplayModeRequest(bytes: invalid))
        invalid = expected
        invalid[4] = 2
        XCTAssertNil(DisplayModeRequest(bytes: invalid))
    }

    func testFrameReaderV4SendsHelloThenLatestModeRequest() throws {
        let (reader, peer) = try makeReader(protocolVersion: 4)
        defer { Darwin.close(peer) }
        reader.start(announceTimeoutMs: 10_000)
        var byte: UInt8 = 0
        XCTAssertEqual(Darwin.recv(peer, &byte, 1, MSG_DONTWAIT), -1, "v4 HELLO is written by the reader pump")
        XCTAssertEqual(errno, EAGAIN)
        XCTAssertFalse(reader.pump(timeoutMs: 0, copy: { _, _, _ in false }))
        XCTAssertEqual(try receiveExactly(peer, count: 16),
                       [0x4f, 0x44, 0x46, 0x54, 4, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])

        let older = try XCTUnwrap(DisplayModeRequest(width: 800, height: 600))
        let latest = try XCTUnwrap(DisplayModeRequest(width: 1600, height: 900))
        XCTAssertTrue(reader.requestDisplayMode(older))
        XCTAssertTrue(reader.requestDisplayMode(latest))
        XCTAssertFalse(reader.pump(timeoutMs: 0, copy: { _, _, _ in false }))
        XCTAssertEqual(try receiveExactly(peer, count: DisplayModeRequest.byteCount), latest.bytes)
        reader.teardown()
    }

    func testFrameReaderV3DoesNotSendDisplayModeRequests() throws {
        let (reader, peer) = try makeReader(protocolVersion: 3)
        defer { Darwin.close(peer) }
        reader.start(announceTimeoutMs: 10_000)
        XCTAssertEqual(try receiveExactly(peer, count: 16),
                       [0x4f, 0x44, 0x46, 0x54, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        XCTAssertFalse(reader.requestDisplayMode(try XCTUnwrap(DisplayModeRequest(width: 800, height: 600))))
        reader.teardown()
        var byte: UInt8 = 0
        XCTAssertEqual(Darwin.recv(peer, &byte, 1, MSG_DONTWAIT), 0, "v3 teardown closes without sending a request")
    }

    func testFrameReaderHandlesPeerCloseWithoutSIGPIPE() throws {
        let (reader, peer) = try makeReader(protocolVersion: 4)
        Darwin.close(peer)
        reader.start(announceTimeoutMs: 10_000)
        XCTAssertTrue(reader.pump(timeoutMs: 0, copy: { _, _, _ in false }))
        XCTAssertTrue(reader.connection.isTerminal)
    }

    private func makeReader(protocolVersion: UInt16) throws -> (FrameReader, Int32) {
        var descriptors: [Int32] = [0, 0]
        let result = descriptors.withUnsafeMutableBufferPointer { buffer in
            socketpair(AF_UNIX, SOCK_STREAM, 0, buffer.baseAddress!)
        }
        guard result == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        return (FrameReader(fd: descriptors[0], protocolVersion: protocolVersion), descriptors[1])
    }

    private func receiveExactly(_ fd: Int32, count: Int) throws -> [UInt8] {
        var bytes = [UInt8](repeating: 0, count: count)
        var received = 0
        while received < count {
            let result = bytes.withUnsafeMutableBytes { raw in
                Darwin.recv(fd, raw.baseAddress! + received, count - received, MSG_DONTWAIT)
            }
            if result > 0 { received += result; continue }
            if result < 0 && errno == EINTR { continue }
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(result == 0 ? EPIPE : errno))
        }
        return bytes
    }
}
