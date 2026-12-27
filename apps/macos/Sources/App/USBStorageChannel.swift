import Combine
import Darwin
import Foundation

/// One stream socket per VMHost session. The sender retains its source descriptor until the
/// executor explicitly closes its copy, or until the session is torn down.
final class USBStorageChannel: ObservableObject {
    enum State: Equatable { case waiting, ready, attaching, attached, detaching, failed }
    @Published private(set) var state: State = .waiting
    @Published private(set) var deviceName: String?
    @Published private(set) var lastError: String?
    @Published private(set) var writable = false
    /// A fresh local generation for every Ready, including a repeated boot ID.
    @Published private(set) var bootGeneration: UUID?
    @Published private(set) var acquisitionInFlight = false
    private let fd: Int32
    private var source: DispatchSourceRead?
    private var heldFD: Int32 = -1
    private var token: UInt64 = 0
    private var bootID: UInt64 = 0
    private var nextCounter: UInt32 = 1
    private var incoming: [UInt8] = []
    // A closed window or VMHost exit must not discard ownership while the peer can still read.
    private var ownershipKeepAlive: USBStorageChannel?
    private var resourceRelease: ((Bool) -> Void)?

    /// A read-only identity for the currently claimed attachment. The USB channel object survives safe eject and
    /// reconnect, so confirmation dialogs use this value to notice a different device on the same channel.
    var attachmentIdentity: String? {
        guard token != 0 else { return nil }
        return "\(bootGeneration?.uuidString ?? "unknown"):\(token)"
    }

    init(fd: Int32) {
        self.fd = fd
        var noSignal: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSignal, socklen_t(MemoryLayout<Int32>.size))
        _ = fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK)
        let source = DispatchSource.makeReadSource(fileDescriptor: fd, queue: .main)
        source.setEventHandler { [weak self] in self?.receive() }
        source.setCancelHandler { Darwin.close(fd) }
        self.source = source
        source.resume()
    }
    deinit { if heldFD >= 0 { Darwin.close(heldFD) }; source?.cancel() }

    static func message(opcode: UInt8, sector: UInt16, token: UInt64) -> [UInt8] {
        var result: [UInt8] = [0x4f, 0x44, 0x55, 0x53, 1, opcode]
        result += withUnsafeBytes(of: sector.littleEndian, Array.init)
        result += withUnsafeBytes(of: token.littleEndian, Array.init)
        return result
    }

    func reserveAcquisition(generation: UUID) -> Bool {
        guard state == .ready, generation == bootGeneration, !acquisitionInFlight, nextCounter <= UInt32(UInt16.max) else { return false }
        acquisitionInFlight = true
        return true
    }
    func beginRecovery() { acquisitionInFlight = true }
    func endAcquisition() { acquisitionInFlight = false }
    func canCommitAcquisition(generation: UUID, isRunning: Bool, isCurrentChannel: Bool) -> Bool {
        acquisitionInFlight && state == .ready && bootGeneration == generation && isRunning && isCurrentChannel
    }

    /// Takes ownership of descriptor even on failure.
    func attach(fd descriptor: Int32, name: String, sector: UInt16, generation: UUID, writable: Bool = false, onRelease: ((Bool) -> Void)? = nil) -> Bool {
        guard state == .ready, !acquisitionInFlight, generation == bootGeneration, bootID != 0,
              nextCounter <= UInt32(UInt16.max), sector == 512 || sector == 4096 else {
            Darwin.close(descriptor); onRelease?(false); return false
        }
        let next = bootID | UInt64(nextCounter)
        nextCounter += 1
        heldFD = descriptor; token = next; deviceName = name; self.writable = writable; ownershipKeepAlive = self; resourceRelease = onRelease; lastError = nil
        guard send(opcode: writable ? 3 : 1, sector: sector, token: next, descriptor: descriptor) else {
            state = .failed; lastError = "send failed"; _ = shutdown(fd, SHUT_WR); return false
        }
        state = .attaching
        return true
    }
    func detach() {
        // A writable medium is detached only by guest eject or machine shutdown.
        guard state == .attached, !writable else { return }
        guard send(opcode: 2, sector: 0, token: token, descriptor: nil) else {
            state = .failed; lastError = "send failed"; _ = shutdown(fd, SHUT_WR); return
        }
        state = .detaching
    }
    private func send(opcode: UInt8, sector: UInt16, token: UInt64, descriptor: Int32?) -> Bool {
        var data = Self.message(opcode: opcode, sector: sector, token: token)
        var control = [UInt8](repeating: 0, count: descriptor == nil ? 0 : 16)
        if let descriptor {
            control.withUnsafeMutableBytes { raw in
                raw.storeBytes(of: UInt32(16), toByteOffset: 0, as: UInt32.self)
                raw.storeBytes(of: Int32(SOL_SOCKET), toByteOffset: 4, as: Int32.self)
                raw.storeBytes(of: Int32(SCM_RIGHTS), toByteOffset: 8, as: Int32.self)
                raw.storeBytes(of: descriptor, toByteOffset: 12, as: Int32.self)
            }
        }
        return data.withUnsafeMutableBytes { bytes in
            control.withUnsafeMutableBytes { ancillary in
                var iov = iovec(iov_base: bytes.baseAddress, iov_len: bytes.count)
                return withUnsafeMutablePointer(to: &iov) { ptr in
                    var header = msghdr(); header.msg_iov = ptr; header.msg_iovlen = 1
                    header.msg_control = ancillary.baseAddress; header.msg_controllen = socklen_t(ancillary.count)
                    var sent = Darwin.sendmsg(fd, &header, 0)
                    while sent < 0 && errno == EINTR { sent = Darwin.sendmsg(fd, &header, 0) }
                    guard sent > 0 else { return false }
                    var offset = sent
                    while offset < bytes.count {
                        let n = Darwin.send(fd, bytes.baseAddress!.advanced(by: offset), bytes.count - offset, 0)
                        if n < 0 && errno == EINTR { continue }
                        guard n > 0 else { return false }
                        offset += n
                    }
                    return true
                }
            }
        }
    }
    private func receive() {
        var bytes = [UInt8](repeating: 0, count: 17)
        // Reject and close any unexpected descriptor rather than leaking a malicious response.
        var control = [UInt8](repeating: 0, count: 256)
        let length = bytes.withUnsafeMutableBytes { data in
            control.withUnsafeMutableBytes { ancillary in
                var iov = iovec(iov_base: data.baseAddress, iov_len: data.count)
                return withUnsafeMutablePointer(to: &iov) { ptr in
                    var header = msghdr(); header.msg_iov = ptr; header.msg_iovlen = 1
                    header.msg_control = ancillary.baseAddress; header.msg_controllen = socklen_t(ancillary.count)
                    let count = Darwin.recvmsg(fd, &header, 0)
                    let used = min(Int(header.msg_controllen), ancillary.count)
                    var offset = 0
                    while offset + 12 <= used {
                        let size = Int(ancillary.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
                        guard size >= 12, offset + size <= used else { break }
                        let level = ancillary.loadUnaligned(fromByteOffset: offset + 4, as: Int32.self)
                        let type = ancillary.loadUnaligned(fromByteOffset: offset + 8, as: Int32.self)
                        if level == SOL_SOCKET && type == SCM_RIGHTS {
                            var pos = offset + 12
                            while pos + 4 <= offset + size { Darwin.close(ancillary.loadUnaligned(fromByteOffset: pos, as: Int32.self)); pos += 4 }
                        }
                        offset += (size + 3) & ~3
                    }
                    if used != 0 || header.msg_flags & (MSG_TRUNC | MSG_CTRUNC) != 0 { return -1 }
                    return count
                }
            }
        }
        if length == 0 { release(); bootID = 0; bootGeneration = nil; state = .failed; source?.cancel(); source = nil; return }
        guard length > 0 else { return }
        incoming.append(contentsOf: bytes.prefix(length))
        while incoming.count >= 16 {
            let message = Array(incoming.prefix(16)); incoming.removeFirst(16)
            guard Array(message[0..<5]) == [0x4f, 0x44, 0x55, 0x53, 1], message[6] == 0, message[7] == 0 else { state = .failed; continue }
            let current = message[8..<16].enumerated().reduce(UInt64(0)) { $0 | (UInt64($1.element) << ($1.offset * 8)) }
            if message[5] == 0x80, current != 0, current & 0xffff == 0 {
                // Ready is sent only after the previous worker has closed its media.
                release(); bootID = current; nextCounter = 1; bootGeneration = UUID(); state = .ready
                continue
            }
            guard current != 0, current == token else { continue }
            switch message[5] {
            case 0x81 where state == .attaching: state = .attached
            case 0x82: release(normal: true); finishRequest()
            case 0xff: release(); lastError = "operation failed"; finishRequest()
            default: break
            }
        }
    }
    private func finishRequest() {
        if nextCounter > UInt32(UInt16.max) { lastError = "boot token space exhausted"; state = .failed }
        else { state = .ready }
    }
    private func release(normal: Bool = false) {
        if heldFD >= 0 { Darwin.close(heldFD); heldFD = -1 }
        token = 0; deviceName = nil; writable = false; let releaseResource = resourceRelease; resourceRelease = nil; releaseResource?(normal); ownershipKeepAlive = nil
    }
}
