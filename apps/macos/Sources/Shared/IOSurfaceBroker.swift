import Foundation
import Darwin

// S10-17 Stage A: typed endpoint relay.  The endpoint intentionally travels
// only as an NSXPC value on REGISTER/GET, never through fd 8 or a plist.

@objc public protocol IOSurfaceBrokerRPC {
    func register(_ endpoint: NSXPCListenerEndpoint, vmhostPID: Int32, reply: @escaping (Bool) -> Void)
    func get(_ reply: @escaping (NSXPCListenerEndpoint?) -> Void)
}

public enum IOSurfaceBrokerInterfaces {
    public static func broker() -> NSXPCInterface {
        let interface = NSXPCInterface(with: IOSurfaceBrokerRPC.self)
        return interface
    }
}

@objc public protocol IOSurfaceDirectRPC { func ping(_ reply: @escaping (Bool) -> Void) }
public enum IOSurfaceDirectInterface { public static func make() -> NSXPCInterface { NSXPCInterface(with: IOSurfaceDirectRPC.self) } }

/// Private, bounded Stage A bootstrap record. No endpoint or capability crosses this stream.
public struct IOSurfaceRelayRecord: Codable {
    public let version: Int
    public let service: String
    public let run: String
    public let epoch: UInt64
    public init(service: String, run: String, epoch: UInt64) {
        self.version = 1; self.service = service; self.run = run; self.epoch = epoch
    }
    public func send(to fd: Int32) -> Bool {
        guard let data = try? JSONEncoder().encode(self), data.count > 0, data.count <= 512 else { return false }
        let bytes = [UInt8(UInt16(data.count) >> 8), UInt8(UInt16(data.count) & 255)] + data
        var offset = 0
        while offset < bytes.count {
            let n = bytes.withUnsafeBytes { Darwin.write(fd, $0.baseAddress!.advanced(by: offset), $0.count - offset) }
            if n < 0 && errno == EINTR { continue }
            guard n > 0 else { return false }; offset += n
        }
        return true
    }
    public static func receive(from fd: Int32) -> IOSurfaceRelayRecord? {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        func readExactly(_ count: Int) -> [UInt8]? {
            var bytes = [UInt8](repeating: 0, count: count); var offset = 0
            while offset < count {
                var poller = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                let now = DispatchTime.now().uptimeNanoseconds
                guard now < deadline else { return nil }
                let remaining = Int32(min((deadline - now + 999_999) / 1_000_000, UInt64(Int32.max)))
                let ready = poll(&poller, 1, remaining)
                if ready < 0 && errno == EINTR { continue }
                guard ready > 0 else { return nil }
                let n = bytes.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress!.advanced(by: offset), count - offset) }
                if n < 0 && errno == EINTR { continue }
                guard n > 0 else { return nil }; offset += n
            }
            return bytes
        }
        guard let header = readExactly(2) else { return nil }
        let length = Int(header[0]) * 256 + Int(header[1])
        guard (1...512).contains(length), let body = readExactly(length),
              let value = try? JSONDecoder().decode(Self.self, from: Data(body)), value.version == 1,
              UUID(uuidString: value.run) != nil, value.epoch > 0,
              value.service.hasPrefix("dev.opendesk.s10-17."), value.service.utf8.count <= 128 else { return nil }
        return value
    }
}

/// One XPC completion, including timeout, wins; late callbacks cannot mutate a returned result.
public final class IOSurfaceOneShot<Value> {
    private let lock = NSLock()
    private let done = DispatchSemaphore(value: 0)
    private var resolved = false
    private var value: Value?
    public init() {}
    public func resolve(_ result: Value) {
        lock.lock()
        guard !resolved else { lock.unlock(); return }
        resolved = true; value = result
        lock.unlock(); done.signal()
    }
    public func wait(seconds: TimeInterval) -> Value? {
        _ = done.wait(timeout: .now() + seconds)
        lock.lock(); defer { lock.unlock() }
        resolved = true
        return value
    }
}
