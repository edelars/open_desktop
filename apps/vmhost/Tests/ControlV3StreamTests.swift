import Darwin
import XCTest
import ODShared
@testable import od_vmhost

final class ControlV3StreamTests: XCTestCase {
    private func pair() -> (Int32, Int32) {
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        var one: Int32 = 1
        XCTAssertEqual(setsockopt(fds[0], SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)), 0)
        return (fds[0], fds[1])
    }
    private func hello() throws -> ControlV3.Frame {
        try ControlV3.Frame(kind: .hello, requestID: 0, payload: [UInt8](repeating: 0, count: 32))
    }
    private func sendBytes(_ fd: Int32, _ bytes: [UInt8]) {
        XCTAssertEqual(bytes.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }, bytes.count)
    }
    func testFragmentedAndBackToBackFrames() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        let stream = ControlV3Stream(fd: host), bytes = try hello().encoded()
        XCTAssertNotEqual(fcntl(host, F_GETFL) & O_NONBLOCK, 0)
        for byte in bytes.dropLast() {
            sendBytes(peer, [byte])
            guard case .wouldBlock = stream.receive() else { return XCTFail("expected partial frame") }
        }
        sendBytes(peer, [bytes.last!] + bytes)
        guard case .frame(let a) = stream.receive(), case .frame(let b) = stream.receive() else { return XCTFail("frames") }
        XCTAssertEqual(a, b)
        shutdown(peer, SHUT_WR)
        guard case .eof = stream.receive() else { return XCTFail("boundary EOF") }
    }
    func testBadHeaderAndPartialEOF() throws {
        do {
            let (host, peer) = pair(); defer { close(host); close(peer) }
            let stream = ControlV3Stream(fd: host)
            var completed = 0
            try stream.enqueue(hello()) { completed += 1 }
            var bytes = try hello().encoded(); bytes[12] = 255
            sendBytes(peer, Array(bytes.prefix(16)))
            guard case .failure(.protocolViolation) = stream.receive() else { return XCTFail("bad length") }
            XCTAssertFalse(stream.hasPendingOutput)
            guard case .failure(.protocolViolation) = stream.drain(),
                  case .failure(.protocolViolation) = stream.receive() else { return XCTFail("sticky failure") }
            XCTAssertThrowsError(try stream.enqueue(hello()))
            XCTAssertEqual(completed, 0)
        }
        do {
            let (host, peer) = pair(); defer { close(host); close(peer) }
            let stream = ControlV3Stream(fd: host)
            sendBytes(peer, [0x4f]); shutdown(peer, SHUT_WR)
            guard case .failure(.protocolViolation) = stream.receive() else { return XCTFail("partial EOF") }
        }
    }
    func testRightsOnPartialFrameAreRejectedAndClosed() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        let stream = ControlV3Stream(fd: host)
        var completed = 0
        try stream.enqueue(hello()) { completed += 1 }
        var pipeFD: [Int32] = [0, 0]; XCTAssertEqual(pipe(&pipeFD), 0)
        defer { close(pipeFD[0]); close(pipeFD[1]) }
        var byte: UInt8 = 0x4f
        var control = [UInt8](repeating: 0, count: 16)
        control.withUnsafeMutableBytes { b in
            b.storeBytes(of: UInt32(16), toByteOffset: 0, as: UInt32.self)
            b.storeBytes(of: Int32(SOL_SOCKET), toByteOffset: 4, as: Int32.self)
            b.storeBytes(of: Int32(SCM_RIGHTS), toByteOffset: 8, as: Int32.self)
            b.storeBytes(of: pipeFD[1], toByteOffset: 12, as: Int32.self)
        }
        let sent = withUnsafeMutablePointer(to: &byte) { p in
            control.withUnsafeMutableBytes { c in
                var iov = iovec(iov_base: p, iov_len: 1)
                return withUnsafeMutablePointer(to: &iov) { ip in
                    var msg = msghdr(); msg.msg_iov = ip; msg.msg_iovlen = 1
                    msg.msg_control = c.baseAddress; msg.msg_controllen = socklen_t(c.count)
                    return sendmsg(peer, &msg, 0)
                }
            }
        }
        XCTAssertEqual(sent, 1)
        close(pipeFD[1]); pipeFD[1] = -1
        guard case .failure(.protocolViolation) = stream.receive() else { return XCTFail("rights") }
        XCTAssertFalse(stream.hasPendingOutput)
        guard case .failure(.protocolViolation) = stream.drain() else { return XCTFail("sticky failure") }
        XCTAssertEqual(completed, 0)
        let flags = fcntl(pipeFD[0], F_GETFL)
        XCTAssertGreaterThanOrEqual(flags, 0)
        XCTAssertEqual(fcntl(pipeFD[0], F_SETFL, flags | O_NONBLOCK), 0)
        var value: UInt8 = 0
        XCTAssertEqual(read(pipeFD[0], &value, 1), 0, "received writer must be closed")
    }
    func testMaximumRightsAreAllClosed() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        let stream = ControlV3Stream(fd: host)
        var pipeFD: [Int32] = [0, 0]; XCTAssertEqual(pipe(&pipeFD), 0)
        defer { close(pipeFD[0]); if pipeFD[1] >= 0 { close(pipeFD[1]) } }
        let count = 254
        var control = [UInt8](repeating: 0, count: 12 + count * 4)
        let controlSize = control.count
        control.withUnsafeMutableBytes { b in
            b.storeBytes(of: UInt32(controlSize), toByteOffset: 0, as: UInt32.self)
            b.storeBytes(of: Int32(SOL_SOCKET), toByteOffset: 4, as: Int32.self)
            b.storeBytes(of: Int32(SCM_RIGHTS), toByteOffset: 8, as: Int32.self)
            for i in 0..<count { b.storeBytes(of: pipeFD[1], toByteOffset: 12 + i * 4, as: Int32.self) }
        }
        var byte: UInt8 = 0x4f
        let sent = withUnsafeMutablePointer(to: &byte) { p in
            control.withUnsafeMutableBytes { c in
                var iov = iovec(iov_base: p, iov_len: 1)
                return withUnsafeMutablePointer(to: &iov) { ip in
                    var msg = msghdr(); msg.msg_iov = ip; msg.msg_iovlen = 1
                    msg.msg_control = c.baseAddress; msg.msg_controllen = socklen_t(c.count)
                    return sendmsg(peer, &msg, 0)
                }
            }
        }
        XCTAssertEqual(sent, 1)
        guard sent == 1 else { return }
        close(pipeFD[1]); pipeFD[1] = -1
        guard case .failure(.protocolViolation) = stream.receive() else { return XCTFail("rights") }
        let flags = fcntl(pipeFD[0], F_GETFL)
        XCTAssertGreaterThanOrEqual(flags, 0)
        XCTAssertEqual(fcntl(pipeFD[0], F_SETFL, flags | O_NONBLOCK), 0)
        var value: UInt8 = 0
        XCTAssertEqual(read(pipeFD[0], &value, 1), 0, "all received writers must be closed")
    }
    func testCompletionWaitsForLastByteAfterBackpressure() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        var size: Int32 = 1024
        XCTAssertEqual(setsockopt(host, SOL_SOCKET, SO_SNDBUF, &size, socklen_t(MemoryLayout<Int32>.size)), 0)
        let stream = ControlV3Stream(fd: host), frame = try hello()
        var completed = 0
        for _ in 0..<1000 { try stream.enqueue(frame) { completed += 1 } }
        guard case .wouldBlock = stream.drain() else { return XCTFail("expected backpressure") }
        XCTAssertLessThan(completed, 1000)
        var buffer = [UInt8](repeating: 0, count: 65536)
        while completed < 1000 {
            let n = recv(peer, &buffer, buffer.count, Int32(MSG_DONTWAIT))
            XCTAssertGreaterThan(n, 0)
            guard n > 0 else { return }
            switch stream.drain() {
            case .wouldBlock, .drained: break
            case .failure: return XCTFail("drain failed")
            }
        }
        XCTAssertEqual(completed, 1000)
    }
    func testRealSendFailureAfterPartialFrameCancelsCompletion() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        let stream = ControlV3Stream(fd: host), frame = try hello()
        var completed = 0
        stream.testWriteLimit = { offset, total in offset < total - 1 ? total - 1 - offset : 0 }
        try stream.enqueue(frame) { completed += 1 }
        try stream.enqueue(frame) { completed += 1 }
        guard case .wouldBlock = stream.drain() else { return XCTFail("partial frame") }
        var prefix = [UInt8](repeating: 0, count: frame.encoded().count - 1)
        XCTAssertEqual(read(peer, &prefix, prefix.count), prefix.count)
        XCTAssertEqual(prefix, Array(frame.encoded().dropLast()))
        XCTAssertEqual(shutdown(host, SHUT_WR), 0)
        stream.testWriteLimit = { _, _ in 1 }
        guard case .failure(.transport) = stream.drain() else { return XCTFail("send failure") }
        XCTAssertEqual(errno, EPIPE)
        XCTAssertFalse(stream.hasPendingOutput)
        guard case .failure(.transport) = stream.receive(),
              case .failure(.transport) = stream.drain() else { return XCTFail("sticky failure") }
        XCTAssertThrowsError(try stream.enqueue(frame))
        XCTAssertEqual(completed, 0)
    }
    func testOutputCompletionAndBound() throws {
        let (host, peer) = pair(); defer { close(host); close(peer) }
        let stream = ControlV3Stream(fd: host)
        let frame = try hello(); var completed = 0
        try stream.enqueue(frame) { completed += 1 }
        XCTAssertEqual(completed, 0)
        guard case .drained = stream.drain() else { return XCTFail("drain") }
        XCTAssertEqual(completed, 1)
        var bytes = [UInt8](repeating: 0, count: frame.encoded().count)
        XCTAssertEqual(read(peer, &bytes, bytes.count), bytes.count)
        XCTAssertEqual(bytes, frame.encoded())
        for _ in 0..<(131072 / bytes.count) { try stream.enqueue(frame) }
        XCTAssertThrowsError(try stream.enqueue(frame))
        guard case .failure(.outputOverflow) = stream.drain() else { return XCTFail("overflow fatal") }
    }
}
