import Darwin
import Foundation
import ODShared

/// A single-owner, nonblocking stream. The owner closes the socket after any fatal result.
final class ControlV3Stream {
    enum Failure: Error, Equatable { case protocolViolation, transport, outputOverflow }
    enum ReadResult { case frame(ControlV3.Frame), wouldBlock, eof, failure(Failure) }
    enum WriteResult { case drained, wouldBlock, failure(Failure) }
    private struct Output { var bytes: [UInt8]; var offset: Int; let completion: (() -> Void)? }
    private let fd: Int32
    private var input: [UInt8] = []
    private var target = 16
    private var output: [Output] = []
    private var outputBytes = 0
    private var failed: Failure?
    #if DEBUG
    // Only completion-bearing output (START ACK) is controlled by host tests.
    var testWriteLimit: ((Int, Int) -> Int)?
    #endif

    init(fd: Int32) {
        self.fd = fd
        var enabled: Int32 = 1
        let flags = fcntl(fd, F_GETFL)
        if flags < 0 || fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0 ||
            setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &enabled, socklen_t(MemoryLayout<Int32>.size)) != 0 {
            failed = .transport
        }
    }

    func receive() -> ReadResult {
        if let failed { return .failure(failed) }
        while true {
            var bytes = [UInt8](repeating: 0, count: target - input.count)
            // Darwin cmsghdr is 12 bytes with 4-byte alignment. A single accepted
            // SCM_RIGHTS record contains at most 254 FDs; reserve space for 256.
            // Truncation is fatal and all descriptors actually exposed are closed.
            var control = [UInt8](repeating: 0, count: 12 + 256 * MemoryLayout<Int32>.size)
            var flags: Int32 = 0
            var controlLength = 0
            let count = bytes.withUnsafeMutableBytes { b in
                control.withUnsafeMutableBytes { c in
                    var iov = iovec(iov_base: b.baseAddress, iov_len: b.count)
                    return withUnsafeMutablePointer(to: &iov) { ptr in
                        var msg = msghdr()
                        msg.msg_iov = ptr; msg.msg_iovlen = 1
                        msg.msg_control = c.baseAddress; msg.msg_controllen = socklen_t(c.count)
                        let n = Darwin.recvmsg(fd, &msg, Int32(MSG_DONTWAIT))
                        flags = msg.msg_flags; controlLength = Int(msg.msg_controllen)
                        return n
                    }
                }
            }
            if count < 0 {
                if errno == EINTR { continue }
                if errno == EAGAIN || errno == EWOULDBLOCK { return .wouldBlock }
                return failRead(.transport)
            }
            if controlLength > 0 {
                Self.closeDescriptors(control, length: controlLength)
            }
            if controlLength > 0 || flags & Int32(MSG_CTRUNC) != 0 { return failRead(.protocolViolation) }
            if count == 0 { return input.isEmpty ? .eof : failRead(.protocolViolation) }
            input.append(contentsOf: bytes.prefix(count))
            if input.count == 16 && target == 16 {
                do { target = 16 + (try ControlV3.payloadLength(header: input, direction: .towardHost)) }
                catch { return failRead(.protocolViolation) }
            }
            if input.count == target {
                do {
                    let frame = try ControlV3.parse(input, direction: .towardHost)
                    input.removeAll(keepingCapacity: false); target = 16
                    return .frame(frame)
                } catch { return failRead(.protocolViolation) }
            }
        }
    }

    var hasPendingOutput: Bool { !output.isEmpty }

    func enqueue(_ frame: ControlV3.Frame, completion: (() -> Void)? = nil) throws {
        if let failed { throw failed }
        let bytes = frame.encoded()
        guard bytes.count <= 131072 - outputBytes else {
            failed = .outputOverflow; output.removeAll(); outputBytes = 0
            throw Failure.outputOverflow
        }
        output.append(Output(bytes: bytes, offset: 0, completion: completion))
        outputBytes += bytes.count
    }

    func drain() -> WriteResult {
        if let failed { return .failure(failed) }
        while !output.isEmpty {
            var count = output[0].bytes.count - output[0].offset
            #if DEBUG
            if output[0].completion != nil, let testWriteLimit {
                let limit = testWriteLimit(output[0].offset, output[0].bytes.count)
                if limit < 0 { failed = .transport; output.removeAll(); outputBytes = 0; return .failure(.transport) }
                if limit == 0 { return .wouldBlock }
                count = min(count, limit)
            }
            #endif
            let n = output[0].bytes.withUnsafeBytes { b in
                Darwin.send(fd, b.baseAddress!.advanced(by: output[0].offset), count, Int32(MSG_DONTWAIT))
            }
            if n < 0 {
                if errno == EINTR { continue }
                if errno == EAGAIN || errno == EWOULDBLOCK { return .wouldBlock }
                failed = .transport; output.removeAll(); outputBytes = 0
                return .failure(.transport)
            }
            guard n > 0 else { failed = .transport; output.removeAll(); outputBytes = 0; return .failure(.transport) }
            output[0].offset += n
            if output[0].offset == output[0].bytes.count {
                outputBytes -= output[0].bytes.count
                let done = output.removeFirst().completion
                done?()
            }
        }
        return .drained
    }

    private func failRead(_ failure: Failure) -> ReadResult {
        failed = failure; input.removeAll(); output.removeAll(); outputBytes = 0
        return .failure(failure)
    }

    private static func closeDescriptors(_ bytes: [UInt8], length: Int) {
        bytes.withUnsafeBytes { b in
            let limit = min(length, b.count)
            var offset = 0
            while offset + 12 <= limit {
                let size = Int(b.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
                let level = b.loadUnaligned(fromByteOffset: offset + 4, as: Int32.self)
                let type = b.loadUnaligned(fromByteOffset: offset + 8, as: Int32.self)
                if level == SOL_SOCKET && type == SCM_RIGHTS {
                    let end = size >= 12 ? min(limit, offset + size) : limit
                    var p = offset + 12
                    while p + 4 <= end {
                        Darwin.close(b.loadUnaligned(fromByteOffset: p, as: Int32.self)); p += 4
                    }
                }
                guard size >= 12, size <= limit - offset else { break }
                offset += (size + 3) & ~3
            }
        }
    }
}
