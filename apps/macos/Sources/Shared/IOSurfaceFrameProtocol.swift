import Foundation

/// C2's fixed-width experimental wire records. Authentication is provided by
/// the bootstrap connection; these types alone do not authenticate a peer.
public enum IOSurfaceFrameWire {
    public static let version: UInt16 = 1
    public static let install: UInt8 = 1, present: UInt8 = 2, close: UInt8 = 3
    public static let pixelFormat: UInt32 = 1

    public struct Identity: Equatable {
        public let run: Data
        public let epoch: UInt64
        public let pool: Data
        public init?(run: Data, epoch: UInt64, pool: Data) {
            guard run.count == 16, pool.count == 16, epoch != 0,
                  run.contains(where: { $0 != 0 }), pool.contains(where: { $0 != 0 }) else { return nil }
            self.run = run; self.epoch = epoch; self.pool = pool
        }
        public init?(runUUID: UUID, epoch: UInt64, poolUUID: UUID) {
            var run = runUUID.uuid; var pool = poolUUID.uuid
            self.init(run: withUnsafeBytes(of: &run) { Data($0) }, epoch: epoch,
                      pool: withUnsafeBytes(of: &pool) { Data($0) })
        }
    }

    public struct Descriptor: Equatable {
        public let identity: Identity
        public let modeEpoch: UInt64
        public init?(identity: Identity, modeEpoch: UInt64) {
            guard modeEpoch != 0 else { return nil }
            self.identity = identity; self.modeEpoch = modeEpoch
        }
        public func encode() -> Data {
            var data = header(IOSurfaceFrameWire.install)
            appendIdentity(identity, to: &data); append(modeEpoch, to: &data)
            for value: UInt32 in [0, 640, 480, 2560, 1, 2] { append(value, to: &data) }
            return data
        }
        public static func decode(_ data: Data) -> Descriptor? {
            let data = Data(data)
            guard validHeader(data, opcode: IOSurfaceFrameWire.install, length: 80),
                  let identity = readIdentity(data), let mode = read64(data, 48),
                  [0, 640, 480, 2560, 1, 2].enumerated().allSatisfy({ read32(data, 56 + 4 * $0.offset) == UInt32($0.element) }) else { return nil }
            return Descriptor(identity: identity, modeEpoch: mode)
        }
    }

    public struct Token: Equatable {
        public let identity: Identity
        public let modeEpoch: UInt64
        public let slot: UInt32
        public let generation: UInt64
        public let lease: UInt64
        public init?(identity: Identity, modeEpoch: UInt64, slot: UInt32, generation: UInt64, lease: UInt64) {
            guard modeEpoch != 0, slot < 2, generation != 0, lease != 0 else { return nil }
            self.identity = identity; self.modeEpoch = modeEpoch; self.slot = slot; self.generation = generation; self.lease = lease
        }
        public func encode() -> Data {
            var data = header(IOSurfaceFrameWire.present)
            appendIdentity(identity, to: &data); append(modeEpoch, to: &data)
            append(UInt32(0), to: &data); append(slot, to: &data); append(generation, to: &data); append(lease, to: &data)
            return data
        }
        public static func decode(_ data: Data) -> Token? {
            let data = Data(data)
            guard validHeader(data, opcode: IOSurfaceFrameWire.present, length: 80),
                  let identity = readIdentity(data), let mode = read64(data, 48), read32(data, 56) == 0,
                  let slot = read32(data, 60), let gen = read64(data, 64), let lease = read64(data, 72) else { return nil }
            return Token(identity: identity, modeEpoch: mode, slot: slot, generation: gen, lease: lease)
        }
    }

    public static func closeRequest(_ identity: Identity) -> Data {
        var data = header(close); appendIdentity(identity, to: &data); return data
    }
    public static func decodeClose(_ value: Data) -> Identity? {
        let data = Data(value)
        guard validHeader(data, opcode: close, length: 48) else { return nil }
        return readIdentity(data)
    }

    /// Success reply contains the exact request bytes, with reply opcode and status/reserved zeros.
    public static func successReply(to request: Data) -> Data? {
        let request = Data(request)
        guard request.count >= 8 else { return nil }
        switch request[6] {
        case install: guard Descriptor.decode(request) != nil else { return nil }
        case present: guard Token.decode(request) != nil else { return nil }
        case close: guard decodeClose(request) != nil else { return nil }
        default: return nil
        }
        var data = request; data[6] |= 0x80; data.append(contentsOf: repeatElement(0, count: 8)); return data
    }
    public static func isSuccessReply(_ response: Data, to request: Data) -> Bool {
        guard let expected = successReply(to: request) else { return false }
        return response == expected
    }

    private static func header(_ opcode: UInt8) -> Data { Data([0x4f, 0x44, 0x49, 0x53, 0, 1, opcode, 0]) }
    private static func validHeader(_ data: Data, opcode: UInt8, length: Int) -> Bool {
        data.count == length && data.prefix(8) == header(opcode)
    }
    private static func append<T: FixedWidthInteger>(_ value: T, to data: inout Data) {
        var be = value.bigEndian; withUnsafeBytes(of: &be) { data.append(contentsOf: $0) }
    }
    private static func appendIdentity(_ identity: Identity, to data: inout Data) {
        data.append(identity.run); append(identity.epoch, to: &data); data.append(identity.pool)
    }
    private static func readIdentity(_ data: Data) -> Identity? {
        guard data.count >= 48, let epoch = read64(data, 24) else { return nil }
        return Identity(run: data.subdata(in: 8..<24), epoch: epoch, pool: data.subdata(in: 32..<48))
    }
    private static func read32(_ data: Data, _ start: Int) -> UInt32? {
        guard start >= 0, data.count >= start + 4 else { return nil }
        return data[start..<start + 4].reduce(UInt32(0)) { ($0 << 8) | UInt32($1) }
    }
    private static func read64(_ data: Data, _ start: Int) -> UInt64? {
        guard start >= 0, data.count >= start + 8 else { return nil }
        return data[start..<start + 8].reduce(UInt64(0)) { ($0 << 8) | UInt64($1) }
    }
}

/// State is confined to its caller's serial owner; a transport callback must post
/// results to that owner rather than invoking guest read/run directly.
public struct IOSurfaceFrameProducerState {
    public enum Slot: Equatable { case free, writing, leased(IOSurfaceFrameWire.Token) }
    public private(set) var slots: [Slot] = [.free, .free]
    public private(set) var closed = false
    private var lastGeneration: UInt64 = 0
    private var lastLease: UInt64 = 0
    public let descriptor: IOSurfaceFrameWire.Descriptor
    public init(descriptor: IOSurfaceFrameWire.Descriptor) { self.descriptor = descriptor }
    public mutating func beginWrite() -> Int? {
        guard !closed, let index = slots.firstIndex(of: .free) else { return nil }
        slots[index] = .writing; return index
    }
    public mutating func publish(slot: Int, generation: UInt64, modeEpoch: UInt64) -> IOSurfaceFrameWire.Token? {
        guard !closed, slots.indices.contains(slot), slots[slot] == .writing,
              modeEpoch == descriptor.modeEpoch, generation > lastGeneration,
              lastLease < UInt64.max,
              let token = IOSurfaceFrameWire.Token(identity: descriptor.identity, modeEpoch: modeEpoch,
                                                    slot: UInt32(slot), generation: generation, lease: lastLease + 1) else {
            close(); return nil
        }
        slots[slot] = .leased(token); lastGeneration = generation; lastLease += 1; return token
    }
    @discardableResult public mutating func release(_ token: IOSurfaceFrameWire.Token) -> Bool {
        guard !closed, slots[Int(token.slot)] == .leased(token) else { close(); return false }
        slots[Int(token.slot)] = .free; return true
    }
    public mutating func close() { closed = true }
}

public struct IOSurfaceFrameConsumerState {
    public private(set) var closed = false
    private var active: [IOSurfaceFrameWire.Token?] = [nil, nil]
    private var lastGeneration: UInt64 = 0
    private var lastLease: UInt64 = 0
    public let descriptor: IOSurfaceFrameWire.Descriptor
    public init(descriptor: IOSurfaceFrameWire.Descriptor) { self.descriptor = descriptor }
    @discardableResult public mutating func accept(_ token: IOSurfaceFrameWire.Token) -> Bool {
        guard !closed, token.identity == descriptor.identity, token.modeEpoch == descriptor.modeEpoch,
              active[Int(token.slot)] == nil, token.generation > lastGeneration, token.lease > lastLease else {
            close(); return false
        }
        active[Int(token.slot)] = token; lastGeneration = token.generation; lastLease = token.lease; return true
    }
    @discardableResult public mutating func finish(_ token: IOSurfaceFrameWire.Token) -> Bool {
        guard !closed, active[Int(token.slot)] == token else { close(); return false }
        active[Int(token.slot)] = nil; return true
    }
    public mutating func close() { closed = true }
}
