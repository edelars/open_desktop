import Foundation

/// Stateless wire validation only. Transport must use recvmsg, close received descriptors and reject ancillary data.
public enum ControlV3 {
    public enum Direction { case towardHost, towardController }
    public enum WireError: Error, Equatable { case header, version, kind, direction, length, reserved, identity, ancillary }
    public enum Kind: UInt16 {
        case hello = 1, ready = 2, configure = 3, prepareTools = 4, start = 6, stop = 9, cancelTools = 13
        case ack = 64, toolsStatus = 71, error = 255
        var request: Bool { self == .hello || self == .configure || self == .prepareTools || self == .start || self == .stop || self == .cancelTools }
        func accepts(_ count: Int) -> Bool {
            switch self {
            case .hello, .ready, .toolsStatus: return count == 32
            case .configure: return count == 1596
            case .prepareTools: return (17...144).contains(count)
            case .start, .cancelTools, .ack: return count == 24
            case .stop: return count == 16
            case .error: return (32...1056).contains(count)
            }
        }
    }
    public struct Frame: Equatable {
        public let kind: Kind
        public let requestID: UInt32
        public let payload: [UInt8]
        /// Validates both newly constructed and received frames. Semantic refusals remain the caller's responsibility.
        public init(kind: Kind, requestID: UInt32, payload: [UInt8]) throws {
            guard kind.accepts(payload.count) else { throw WireError.length }
            self.kind = kind; self.requestID = requestID; self.payload = payload
            try validateStructure()
        }
        public func encoded() -> [UInt8] {
            var b: [UInt8] = [0x4f, 0x44, 0x43, 0x50]
            b.v3put(UInt16(3)); b.v3put(kind.rawValue); b.v3put(requestID); b.v3put(UInt32(payload.count))
            b.append(contentsOf: payload)
            return b
        }
        private func validateStructure() throws {
            let p = payload
            func zero(_ range: Range<Int>) throws {
                guard p[range].allSatisfy({ $0 == 0 }) else { throw WireError.reserved }
            }
            switch kind {
            case .hello:
                guard requestID == 0 else { throw WireError.identity }
                try zero(12..<16); try zero(24..<32)
                guard p.v3read(UInt32.self, 4) & p.v3read(UInt32.self, 8) == 0 else { throw WireError.reserved }
            case .ready:
                guard requestID == 0 else { throw WireError.identity }
                try zero(24..<32)
            case .configure:
                guard requestID != 0 else { throw WireError.identity }
                // The first 1588 bytes have exactly the v2 structural layout, not v2 value rules.
                _ = try ControlV2Configure.parse(Array(p.prefix(1588)))
            case .prepareTools:
                guard requestID != 0 else { throw WireError.identity }
                let n = Int(p.v3read(UInt16.self, 8))
                guard (1...128).contains(n), p.count == 16 + n else { throw WireError.length }
                try zero(10..<16)
            case .cancelTools:
                guard requestID != 0 else { throw WireError.identity }
                try zero(20..<24)
            case .start, .stop:
                guard requestID != 0 else { throw WireError.identity }
            case .ack:
                guard requestID != 0 else { throw WireError.identity }
                guard let acked = Kind(rawValue: p.v3read(UInt16.self, 0)), acked.request, acked != .hello,
                      p.v3read(UInt16.self, 2) <= 2, p.v3read(UInt32.self, 4) <= 2 else { throw WireError.reserved }
            case .toolsStatus:
                guard requestID == 0, p.v3read(UInt64.self, 0) != 0,
                      p.v3read(UInt64.self, 8) != 0, p.v3read(UInt32.self, 16) != 0 else { throw WireError.identity }
                try zero(28..<32)
                let phase = p.v3read(UInt32.self, 20), failure = p.v3read(UInt32.self, 24)
                guard (1...5).contains(phase), (phase == 4 ? (1...32).contains(failure) : failure == 0) else { throw WireError.reserved }
            case .error:
                let n = Int(p.v3read(UInt16.self, 12))
                guard (1...32).contains(p.v3read(UInt32.self, 0)), p.v3read(UInt32.self, 8) <= 2 else { throw WireError.reserved }
                guard p.count == 32 + n, n <= 1024 else { throw WireError.length }
                let flags = p.v3read(UInt16.self, 6), failedKind = p.v3read(UInt16.self, 4)
                guard flags & ~UInt16(3) == 0 else { throw WireError.reserved }
                if requestID == 0 {
                    guard flags & 2 != 0, failedKind == 0 || failedKind == Kind.hello.rawValue else { throw WireError.identity }
                } else {
                    guard let failed = Kind(rawValue: failedKind), failed.request, failed != .hello else { throw WireError.identity }
                }
                try zero(14..<16)
            }
        }
        /// Invalid bytes are a semantic invalid_release, not a fatal structural error.
        public var validReleaseSelector: Bool {
            guard kind == .prepareTools else { return false }
            let bytes = payload.dropFirst(16)
            guard bytes != [46], bytes != [46, 46] else { return false }
            return bytes.allSatisfy { (65...90).contains($0) || (97...122).contains($0) || (48...57).contains($0) || $0 == 46 || $0 == 95 || $0 == 45 }
        }
        /// First invalid CONFIGURE field offset, after successful structural parsing.
        public var invalidConfigurationOffset: Int? {
            guard kind == .configure, let c = try? ControlV2Configure.parse(Array(payload.prefix(1588))) else { return nil }
            if c.machineProfile != 64 { return 0 }
            if !(256...65344).contains(c.memoryMiB) || c.memoryMiB % 2 != 0 { return 4 }
            if c.vcpuCount != 1 { return 8 }
            if c.displayScreens != 1 { return 10 }
            if c.network != 0 { return 12 }; if c.audio != 0 { return 13 }
            if c.clipboardSync != 0 { return 14 }; if c.bootMedia != 0 { return 15 }
            if !c.sharedFolders.isEmpty { return 17 }
            for (i, d) in c.disks.enumerated() {
                let base = 20 + i * 256
                if d.source != 1 && d.source != 2 { return base }
                if d.format != 1 { return base + 1 }; if d.writable > 1 { return base + 2 }
                if d.source == 2 && d.nameLength != 0 { return base + 3 }
                if d.source == 1 && (!ControlV2Names.isValidDiskName(d.name) || c.disks[..<i].contains(where: { $0.source == 1 && $0.name == d.name })) { return base + 4 }
            }
            if payload.v3read(UInt64.self, 1588) > 253402300799 { return 1588 }
            return nil
        }
    }
    /// Parses exactly one frame; callers must bound stream buffering before invoking this method.
    public static func parse(_ bytes: [UInt8], direction: Direction, hasAncillary: Bool = false) throws -> Frame {
        guard !hasAncillary else { throw WireError.ancillary }
        let n = try payloadLength(header: Array(bytes.prefix(16)), direction: direction)
        guard bytes.count == 16 + n else { throw WireError.length }
        let kind = Kind(rawValue: bytes.v3read(UInt16.self, 6))!
        return try Frame(kind: kind, requestID: bytes.v3read(UInt32.self, 8), payload: Array(bytes.dropFirst(16)))
    }
    /// Validate the complete header before allocating or reading its payload.
    public static func payloadLength(header bytes: [UInt8], direction: Direction) throws -> Int {
        guard bytes.count == 16, Array(bytes[0..<4]) == [0x4f, 0x44, 0x43, 0x50] else { throw WireError.header }
        guard bytes.v3read(UInt16.self, 4) == 3 else { throw WireError.version }
        guard let kind = Kind(rawValue: bytes.v3read(UInt16.self, 6)) else { throw WireError.kind }
        guard kind.request == (direction == .towardHost) else { throw WireError.direction }
        let n = Int(bytes.v3read(UInt32.self, 12))
        guard n <= 65520, kind.accepts(n) else { throw WireError.length }
        return n
    }
}
private extension Array where Element == UInt8 {
    func v3read<T: FixedWidthInteger>(_ type: T.Type, _ offset: Int) -> T {
        var v: T = 0
        for i in 0..<MemoryLayout<T>.size { v |= T(self[offset + i]) << (i * 8) }
        return v
    }
    mutating func v3put<T: FixedWidthInteger>(_ value: T) {
        for i in 0..<MemoryLayout<T>.size { append(UInt8(truncatingIfNeeded: value >> (i * 8))) }
    }
}

extension ControlV3 {
    /// Typed payloads preserve semantic values so the session can return the specified refusal.
    public enum Message {
        case hello(profile: UInt32, required: UInt32, optional: UInt32, productVersion: UInt32, mediaVersion: UInt32)
        case ready(profile: UInt32, selected: UInt32, productVersion: UInt32, productCaps: UInt32, mediaVersion: UInt32, toolsAdmission: UInt32)
        case configure(ControlV2Configure, rtc: UInt64)
        case prepare(config: UInt64, release: [UInt8])
        case cancel(config: UInt64, preparation: UInt64, request: UInt32)
        case start(operation: UInt64, config: UInt64, preparation: UInt64)
        case stop(operation: UInt64, config: UInt64)
        case ack(kind: UInt16, status: UInt16, state: UInt32, config: UInt64, preparation: UInt64)
        case toolsStatus(config: UInt64, preparation: UInt64, request: UInt32, phase: UInt32, failure: UInt32)
        case error(code: UInt32, failedKind: UInt16, flags: UInt16, state: UInt32, aux0: UInt64, aux1: UInt64, detail: [UInt8])

        /// Constructs a frame and runs exactly the same structural checks as decoding.
        public func frame(requestID: UInt32) throws -> Frame {
            var p: [UInt8] = []
            let kind: Kind
            switch self {
            case let .hello(profile, required, optional, productVersion, mediaVersion):
                kind = .hello; p.v3put(profile); p.v3put(required); p.v3put(optional); p.v3put(UInt32(0)); p.v3put(productVersion); p.v3put(mediaVersion); p.v3put(UInt64(0))
            case let .ready(profile, selected, productVersion, productCaps, mediaVersion, toolsAdmission):
                kind = .ready; p.v3put(profile); p.v3put(selected); p.v3put(productVersion); p.v3put(productCaps); p.v3put(mediaVersion); p.v3put(toolsAdmission); p.v3put(UInt64(0))
            case let .configure(config, rtc):
                kind = .configure
                guard config.disks.count <= 4, config.sharedFolders.count <= 8,
                      config.disks.allSatisfy({ $0.name.count <= ControlV2.maxDiskNameLength && Int($0.nameLength) == $0.name.count }),
                      config.sharedFolders.allSatisfy({ $0.guestName.count <= 64 }) else { throw WireError.length }
                p = config.encoded(); p.v3put(rtc)
            case let .prepare(config, release):
                kind = .prepareTools
                guard (1...128).contains(release.count) else { throw WireError.length }
                p.v3put(config); p.v3put(UInt16(release.count)); p.v3put(UInt16(0)); p.v3put(UInt32(0)); p += release
            case let .cancel(config, preparation, request):
                kind = .cancelTools; p.v3put(config); p.v3put(preparation); p.v3put(request); p.v3put(UInt32(0))
            case let .start(operation, config, preparation):
                kind = .start; p.v3put(operation); p.v3put(config); p.v3put(preparation)
            case let .stop(operation, config):
                kind = .stop; p.v3put(operation); p.v3put(config)
            case let .ack(acked, status, state, config, preparation):
                kind = .ack; p.v3put(acked); p.v3put(status); p.v3put(state); p.v3put(config); p.v3put(preparation)
            case let .toolsStatus(config, preparation, request, phase, failure):
                kind = .toolsStatus; p.v3put(config); p.v3put(preparation); p.v3put(request); p.v3put(phase); p.v3put(failure); p.v3put(UInt32(0))
            case let .error(code, failed, flags, state, aux0, aux1, detail):
                kind = .error
                guard detail.count <= 1024, !detail.contains(0), String(bytes: detail, encoding: .utf8) != nil else { throw WireError.length }
                p.v3put(code); p.v3put(failed); p.v3put(flags); p.v3put(state); p.v3put(UInt16(detail.count)); p.v3put(UInt16(0)); p.v3put(aux0); p.v3put(aux1); p += detail
            }
            return try Frame(kind: kind, requestID: requestID, payload: p)
        }
    }
}

extension ControlV3.Frame {
    public func message() throws -> ControlV3.Message {
        let p = payload
        func u16(_ o: Int) -> UInt16 { p.v3read(UInt16.self, o) }
        func u32(_ o: Int) -> UInt32 { p.v3read(UInt32.self, o) }
        func u64(_ o: Int) -> UInt64 { p.v3read(UInt64.self, o) }
        switch kind {
        case .hello: return .hello(profile: u32(0), required: u32(4), optional: u32(8), productVersion: u32(16), mediaVersion: u32(20))
        case .ready: return .ready(profile: u32(0), selected: u32(4), productVersion: u32(8), productCaps: u32(12), mediaVersion: u32(16), toolsAdmission: u32(20))
        case .configure: return .configure(try ControlV2Configure.parse(Array(p.prefix(1588))), rtc: u64(1588))
        case .prepareTools: return .prepare(config: u64(0), release: Array(p.dropFirst(16)))
        case .cancelTools: return .cancel(config: u64(0), preparation: u64(8), request: u32(16))
        case .start: return .start(operation: u64(0), config: u64(8), preparation: u64(16))
        case .stop: return .stop(operation: u64(0), config: u64(8))
        case .ack: return .ack(kind: u16(0), status: u16(2), state: u32(4), config: u64(8), preparation: u64(16))
        case .toolsStatus: return .toolsStatus(config: u64(0), preparation: u64(8), request: u32(16), phase: u32(20), failure: u32(24))
        case .error: return .error(code: u32(0), failedKind: u16(4), flags: u16(6), state: u32(8), aux0: u64(16), aux1: u64(24), detail: Array(p.dropFirst(32)))
        }
    }
}

extension ControlV3.Frame {
    /// Checks negotiation independently of framing; callers choose the corresponding refusal.
    public func validHelloNegotiation() -> Bool {
        guard kind == .hello else { return false }
        let required = payload.v3read(UInt32.self, 4), optional = payload.v3read(UInt32.self, 8)
        let requested = required | optional
        return payload.v3read(UInt32.self, 0) == 64 && required & 1 != 0 && required & ~UInt32(3) == 0 &&
            payload.v3read(UInt32.self, 16) == 0x00010000 &&
            payload.v3read(UInt32.self, 20) == (requested & 2 != 0 ? 0x00010000 : 0)
    }
    /// READY validation requires the original HELLO; this does not claim production trust.
    public func validReady(for hello: ControlV3.Frame) -> Bool {
        guard kind == .ready, hello.validHelloNegotiation() else { return false }
        let selected = payload.v3read(UInt32.self, 4), required = hello.payload.v3read(UInt32.self, 4)
        let requested = required | hello.payload.v3read(UInt32.self, 8)
        let caps = payload.v3read(UInt32.self, 12), admission = payload.v3read(UInt32.self, 20)
        return payload.v3read(UInt32.self, 0) == 64 && selected & ~UInt32(3) == 0 && selected & required == required &&
            selected & ~requested == 0 && selected & 1 != 0 && payload.v3read(UInt32.self, 8) == 0x00010000 &&
            caps & 1 != 0 && (selected & 2 == 0 || caps & 2 != 0) &&
            payload.v3read(UInt32.self, 16) == (selected & 2 != 0 ? 0x00010000 : 0) &&
            admission <= 1 && (selected & 2 != 0 || admission == 0)
    }
    /// Match an event or cancellation against the currently owned preparation.
    public func matchesPreparation(config: UInt64, preparation: UInt64, request: UInt32) -> Bool {
        guard kind == .cancelTools || kind == .toolsStatus, config != 0, preparation != 0, request != 0 else { return false }
        return payload.v3read(UInt64.self, 0) == config && payload.v3read(UInt64.self, 8) == preparation && payload.v3read(UInt32.self, 16) == request
    }
}
