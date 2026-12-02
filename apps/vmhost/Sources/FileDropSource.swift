import Darwin
import Foundation

/// Owns the supplied descriptor and prepares the snapshot synchronously on the caller's worker.
enum FileDropSource {
    enum PreparationError: Error, Equatable {
        case descriptor(Int32)
        case notRegularFile
        case notReadOnly
        case tooLarge
        case read(Int32)
    }

    private static let maximumBytes = 16_777_216

    static func prepare(adopting fd: Int32, requestID: UInt64) throws -> AgentService.PreparedFileTransfer {
        defer { _ = close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0 else { throw PreparationError.descriptor(errno) }
        guard (info.st_mode & mode_t(S_IFMT)) == mode_t(S_IFREG) else { throw PreparationError.notRegularFile }
        let flags = fcntl(fd, F_GETFL)
        guard flags != -1 else { throw PreparationError.descriptor(errno) }
        guard flags & O_ACCMODE == O_RDONLY else { throw PreparationError.notReadOnly }
        guard info.st_size >= 0, info.st_size <= maximumBytes else { throw PreparationError.tooLarge }

        var path = [CChar](repeating: -1, count: Int(MAXPATHLEN))
        let pathResult = path.withUnsafeMutableBufferPointer { fcntl(fd, F_GETPATH, $0.baseAddress!) }
        let name = pathResult == -1 ? nil : nameHint(path)
        var bytes: [UInt8] = []
        bytes.reserveCapacity(Int(info.st_size))
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            let count = min(buffer.count, maximumBytes + 1 - bytes.count)
            let n = buffer.withUnsafeMutableBytes { pread(fd, $0.baseAddress!, count, off_t(bytes.count)) }
            if n < 0 {
                if errno == EINTR { continue }
                throw PreparationError.read(errno)
            }
            if n == 0 { break }
            bytes.append(contentsOf: buffer.prefix(n))
            guard bytes.count <= maximumBytes else { throw PreparationError.tooLarge }
        }
        if let name, let prepared = AgentService.PreparedFileTransfer.prepare(name: name, bytes: bytes) {
            return prepared
        }
        // The decimal request identifier and this prefix always satisfy the ODAG name rule.
        return AgentService.PreparedFileTransfer.prepare(name: "Dropped File \(requestID)", bytes: bytes)!
    }

    /// F_GETPATH is only a hint: reject unterminated or non-UTF-8 paths before validation by ODAG.
    static func nameHint(_ path: [CChar]) -> String? {
        guard let end = path.firstIndex(of: 0) else { return nil }
        let raw = path[..<end].map { UInt8(bitPattern: $0) }
        let start = raw.lastIndex(of: 0x2f).map { $0 + 1 } ?? 0
        let component = raw[start...]
        return String(bytes: component, encoding: .utf8)
    }
}
