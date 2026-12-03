import Foundation
import Darwin
import IOSurface
import ODAtomics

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

@objc public protocol IOSurfaceDirectRPC {
    func challenge(_ helperNonce: Data, reply: @escaping (Data?, Data?) -> Void)
    func authenticate(_ helperMAC: Data, reply: @escaping (Bool) -> Void)
    func ping(_ reply: @escaping (Bool) -> Void)
    func offerSurface(_ surfaces: [IOSurface], generation: Int, reply: @escaping (Bool) -> Void)
    func releaseSurface(reply: @escaping ([IOSurface]) -> Void)
    func finishSurface(reply: @escaping (Bool) -> Void)
    func installPool(_ descriptor: Data, surfaces: [IOSurface], reply: @escaping (Data) -> Void)
    func present(_ token: Data, reply: @escaping (Data) -> Void)
    func closePool(_ identity: Data, reply: @escaping (Data) -> Void)
}
public enum IOSurfaceDirectInterface {
    public static func make() -> NSXPCInterface {
        let interface = NSXPCInterface(with: IOSurfaceDirectRPC.self)
        od_xpc_allow_surface_arrays(Unmanaged.passUnretained(interface).toOpaque())
        return interface
    }
}

/// Private C3-only interfaces. They are installed only by the explicit GPU
/// fixture; production and CPU-only direct connections retain the v1 API.
@objc public protocol IOSurfaceGPUAppRPC: IOSurfaceDirectRPC {
    func drainPool(_ snapshot: Data, reply: @escaping (Data) -> Void)
}
@objc public protocol IOSurfaceGPUHelperRPC {
    func presented(_ evidence: Data, reply: @escaping (Data) -> Void)
    func requestDrain(_ identity: Data, reply: @escaping (Data) -> Void)
}
public enum IOSurfaceGPUInterfaces {
    public static func app() -> NSXPCInterface {
        let interface = NSXPCInterface(with: IOSurfaceGPUAppRPC.self)
        od_xpc_allow_surface_arrays(Unmanaged.passUnretained(interface).toOpaque())
        return interface
    }
    public static func helper() -> NSXPCInterface { NSXPCInterface(with: IOSurfaceGPUHelperRPC.self) }
}

/// Versioned private bootstrap; capability is sent only through inherited fd 8.
public struct IOSurfaceRelayRecord: Codable {
    public let version: Int
    public let service: String
    public let run: String
    public let epoch: UInt64
    public private(set) var capability: Data
    public let app: IOSurfacePeerIdentity
    public let broker: IOSurfacePeerIdentity
    public let deadline: UInt64
    public let testCrossService: String?
    public init(service: String, run: String, epoch: UInt64, capability: Data,
                app: IOSurfacePeerIdentity, broker: IOSurfacePeerIdentity, deadline: UInt64, testCrossService: String? = nil) {
        self.version = 2; self.service = service; self.run = run; self.epoch = epoch
        self.capability = capability; self.app = app; self.broker = broker; self.deadline = deadline; self.testCrossService = testCrossService
    }
    public mutating func clearCapability() {
        IOSurfaceIdentity.erase(&capability)
    }
    public func send(to fd: Int32) -> Bool {
        guard var data = try? JSONEncoder().encode(self) else { return false }
        defer { IOSurfaceIdentity.erase(&data) }
        guard data.count > 0, data.count <= 2048 else { return false }
        var bytes = [UInt8(UInt16(data.count) >> 8), UInt8(UInt16(data.count) & 255)] + data
        defer { bytes.withUnsafeMutableBytes { if let base = $0.baseAddress { _ = memset_s(base, $0.count, 0, $0.count) } } }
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
            var complete = false
            defer {
                if !complete { bytes.withUnsafeMutableBytes { if let base = $0.baseAddress { _ = memset_s(base, $0.count, 0, $0.count) } } }
            }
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
            complete = true
            return bytes
        }
        guard let header = readExactly(2) else { return nil }
        let length = Int(header[0]) * 256 + Int(header[1])
        guard (1...2048).contains(length), var body = readExactly(length) else { return nil }
        defer { body.withUnsafeMutableBytes { if let base = $0.baseAddress { _ = memset_s(base, $0.count, 0, $0.count) } } }
        var encoded = Data(body)
        defer { IOSurfaceIdentity.erase(&encoded) }
        guard var value = try? JSONDecoder().decode(Self.self, from: encoded) else { return nil }
        guard value.version == 2, value.capability.count == 32,
              value.app.cdhash.count == 20, value.broker.cdhash.count == 20,
              value.app.pid > 0, value.broker.pid > 0, value.deadline > DispatchTime.now().uptimeNanoseconds,
              UUID(uuidString: value.run) != nil, value.epoch > 0,
              value.service.hasPrefix("dev.opendesk.s10-17."), value.service.utf8.count <= 128,
              value.testCrossService == nil || (value.testCrossService!.hasPrefix("dev.opendesk.s10-17.") &&
                                                value.testCrossService!.utf8.count <= 128 && value.testCrossService! != value.service)
              else { value.clearCapability(); return nil }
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
