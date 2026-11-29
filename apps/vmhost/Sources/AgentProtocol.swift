import Foundation
#if canImport(ODShared)
import ODShared
#endif

// Frames of the guest agent protocol, version 1 (protocols/guest/AGENT_PROTOCOL_V1.md, S11-20), on the host side (S11-22).
//
// This file is the byte level only: CRC32 (section 2.1), the 24-byte header (section 2), the stream parser with resynchronization
// (section 7) and the payloads the host sends or checks (sections 5, 8). It has no clock of its own and no channel: bytes come in
// through `AgentStreamParser.append`, time comes in as a monotonic nanosecond value. Every field from the guest is untrusted and
// is checked before use; a malformed frame is a protocol result (an `ERROR` frame or a counter), never a trap.

/// CRC-32 IEEE 802.3, reflected polynomial 0xEDB88320 (section 2.1). The table is built here from the polynomial; no system CRC.
enum AgentCRC32 {
    static let table: [UInt32] = (0..<256).map { index -> UInt32 in
        var value = UInt32(index)
        for _ in 0..<8 { value = value & 1 != 0 ? (value >> 1) ^ 0xEDB8_8320 : value >> 1 }
        return value
    }

    static func checksum<C: Collection>(_ bytes: C) -> UInt32 where C.Element == UInt8 {
        var crc: UInt32 = 0xFFFF_FFFF
        for byte in bytes { crc = table[Int((crc ^ UInt32(byte)) & 0xFF)] ^ (crc >> 8) }
        return crc ^ 0xFFFF_FFFF
    }
}

/// Frame types of v1 (section 4).
enum AgentFrameType: UInt16 {
    case hello = 0x0001
    case capabilities = 0x0002
    case ping = 0x0003
    case pong = 0x0004
    case error = 0x0005
    case timeSync = 0x0010
    case timeSyncAck = 0x0011
    case shutdownRequest = 0x0020
    case shutdownAck = 0x0021
    case shutdownDone = 0x0022
    case clipboardSet = 0x0030
    case clipboardAck = 0x0031
    case fileOffer = 0x0040
    case fileOfferReply = 0x0041
    case fileChunk = 0x0042
    case fileChunkAck = 0x0043
    case fileDone = 0x0044
    case fileResult = 0x0045
    case fileCancel = 0x0046

    /// Types the host accepts from the agent (direction A→H or both). Everything else from the agent is `unsupported_type`.
    var isAgentToHost: Bool {
        switch self {
        case .hello, .ping, .pong, .error, .timeSyncAck, .shutdownAck, .shutdownDone, .clipboardSet, .clipboardAck,
             .fileOfferReply, .fileChunkAck, .fileResult, .fileCancel:
            return true
        case .capabilities, .timeSync, .shutdownRequest, .fileOffer, .fileChunk, .fileDone:
            return false
        }
    }
}

/// `ERROR` codes (section 8).
enum AgentErrorCode: UInt16 {
    case unsupportedVersion = 1
    case unsupportedType = 2
    case invalidPayload = 3
    case payloadTooLarge = 4
    case notReady = 5
    case busy = 6
    case disabled = 7
    case `internal` = 8
}

/// Capability bits of `HELLO` and `CAPABILITIES` (section 5.1).
enum AgentCapability {
    static let clipboard: UInt32 = 1 << 0
    static let fileDrop: UInt32 = 1 << 1
    static let shutdown: UInt32 = 1 << 2
    static let timeSet: UInt32 = 1 << 3
}

enum AgentProtocol {
    static let magic: [UInt8] = Array("ODAG".utf8)
    static let version: UInt16 = 1
    static let headerLength = 24
    static let maxPayload = 61_440
    static let maxFrame = headerLength + maxPayload
    /// The receive limit of both sides until `HELLO`/`CAPABILITIES` are exchanged (section 2).
    static let preHelloMaxPayload = 1_024
    static let maxBuildLength = 64
}

struct AgentFrame: Equatable {
    var version: UInt16 = AgentProtocol.version
    var type: UInt16
    var seq: UInt32
    var payload: [UInt8]

    init(type: AgentFrameType, seq: UInt32, payload: [UInt8]) {
        self.type = type.rawValue
        self.seq = seq
        self.payload = payload
    }

    init(version: UInt16, rawType: UInt16, seq: UInt32, payload: [UInt8]) {
        self.version = version
        self.type = rawType
        self.seq = seq
        self.payload = payload
    }

    func encoded() -> [UInt8] {
        var header = AgentProtocol.magic
        header.appendLE(version)
        header.appendLE(type)
        header.appendLE(seq)
        header.appendLE(UInt32(payload.count))
        header.appendLE(payload.isEmpty ? 0 : AgentCRC32.checksum(payload))
        header.appendLE(AgentCRC32.checksum(header))
        return header + payload
    }
}

// MARK: payloads

/// `HELLO` (section 5.1) after validation.
struct AgentHello: Equatable {
    var protoMin: UInt16
    var protoMax: UInt16
    var capabilityBits: UInt32
    var maxPayload: UInt32
    var osKind: UInt8
    var build: String

    /// Section 5.1 field rules. Returns the offset of the first bad field (`invalid_payload` detail).
    static func parse(_ payload: [UInt8]) -> Result<AgentHello, AgentPayloadViolation> {
        guard payload.count >= 16 else { return .failure(.init(offset: 0)) }
        let buildLength = Int(payload.readLE(UInt16.self, at: 14))
        guard buildLength <= AgentProtocol.maxBuildLength else { return .failure(.init(offset: 14)) }
        guard payload.count == 16 + buildLength else { return .failure(.init(offset: 0)) }
        let protoMin = payload.readLE(UInt16.self, at: 0)
        let protoMax = payload.readLE(UInt16.self, at: 2)
        guard protoMin >= 1 else { return .failure(.init(offset: 0)) }
        guard protoMax >= protoMin else { return .failure(.init(offset: 2)) }
        let maxPayload = payload.readLE(UInt32.self, at: 8)
        guard (UInt32(AgentProtocol.preHelloMaxPayload)...UInt32(AgentProtocol.maxPayload)).contains(maxPayload) else {
            return .failure(.init(offset: 8))
        }
        let osKind = payload[12]
        guard osKind <= 2 else { return .failure(.init(offset: 12)) }
        guard payload[13] == 0 else { return .failure(.init(offset: 13)) }
        let buildBytes = Array(payload[16...])
        guard !buildBytes.contains(0), let build = String(bytes: buildBytes, encoding: .utf8) else {
            return .failure(.init(offset: 16))
        }
        return .success(AgentHello(protoMin: protoMin, protoMax: protoMax, capabilityBits: payload.readLE(UInt32.self, at: 4),
                                   maxPayload: maxPayload, osKind: osKind, build: build))
    }
}

struct AgentPayloadViolation: Error, Equatable {
    /// Offset of the field that failed (`ERROR invalid_payload` detail), `0` when no single field is to blame.
    let offset: UInt32
}

enum AgentPayload {
    static func capabilities(selectedVersion: UInt16, enabledBits: UInt32, maxPayload: UInt32, timeSyncPeriodS: UInt32,
                             hostSessionID: UInt64) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.appendLE(selectedVersion)
        bytes.appendLE(UInt16(0))
        bytes.appendLE(enabledBits)
        bytes.appendLE(maxPayload)
        bytes.appendLE(timeSyncPeriodS)
        bytes.appendLE(hostSessionID)
        return bytes
    }

    static func error(code: AgentErrorCode, offendingType: UInt16, detail: UInt32) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.appendLE(code.rawValue)
        bytes.appendLE(offendingType)
        bytes.appendLE(detail)
        return bytes
    }

    static func nonce(_ value: UInt64) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.appendLE(value)
        return bytes
    }

    /// `TIME_SYNC` (section 5.3): `reason` 1 after `HELLO`, 2 after `RESUME`, 3 periodic.
    static func timeSync(hostUTCNs: Int64, hostMonoNs: UInt64, reason: UInt32) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.appendLE(UInt64(bitPattern: hostUTCNs))
        bytes.appendLE(hostMonoNs)
        bytes.appendLE(reason)
        bytes.appendLE(UInt32(0))
        return bytes
    }

    static func shutdownRequest(hostTimeoutMs: UInt32) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.appendLE(hostTimeoutMs)
        bytes.appendLE(UInt32(0))
        return bytes
    }
}

// MARK: stream parser (section 7)

/// What the parser hands out: a frame whose header and payload CRC are valid, or a refusal the host answers with `ERROR`
/// (section 7 steps 3 and 5). Frames with a bad CRC, a zero version or a byte timeout are dropped and only counted.
enum AgentParsed: Equatable {
    case frame(AgentFrame)
    /// Step 3: the declared length is above what the host accepts. `seq` and `type` are those of the rejected header.
    case tooLarge(seq: UInt32, type: UInt16, limit: UInt32)
}

/// Counters of section 7 step 6.
struct AgentStreamCounters: Equatable {
    var droppedBytes: UInt64 = 0
    var headerCRCErrors: UInt64 = 0
    var payloadCRCErrors: UInt64 = 0
    var byteTimeouts: UInt64 = 0
    var zeroVersion: UInt64 = 0
    var tooLarge: UInt64 = 0
}

/// Finite automaton of section 7 over an untrusted byte stream. It keeps at most one maximal frame plus one read chunk of bytes:
/// a candidate frame that fails is dropped by its first byte only, so a real frame inside it is still found.
struct AgentStreamParser {
    /// `T_BYTE` (section 7, 2 s, hypothesis).
    static let byteTimeoutNs: UInt64 = 2_000_000_000

    private(set) var buffer: [UInt8] = []
    private var lastByteNs: UInt64 = 0
    private(set) var counters = AgentStreamCounters()
    /// The receive limit the host has declared: 1 024 before `CAPABILITIES`, then `CAPABILITIES.max_payload`.
    var receiveLimit = AgentProtocol.preHelloMaxPayload

    /// The most bytes the caller should read before the next `next`: one maximal frame may be in the buffer.
    var room: Int { max(0, 2 * AgentProtocol.maxFrame - buffer.count) }

    mutating func append<C: Collection>(_ bytes: C, nowNs: UInt64) where C.Element == UInt8 {
        guard !bytes.isEmpty else { return }
        buffer.append(contentsOf: bytes)
        lastByteNs = nowNs
    }

    /// The deadline of the `T_BYTE` timeout of a partial candidate, nil when nothing waits for bytes.
    func byteDeadline() -> UInt64? {
        buffer.isEmpty ? nil : lastByteNs + Self.byteTimeoutNs
    }

    /// Takes the next result; nil when more bytes are needed. Call until nil after every `append` and on the `T_BYTE` deadline.
    mutating func next(nowNs: UInt64) -> AgentParsed? {
        let magic = AgentProtocol.magic
        while !buffer.isEmpty {
            // Step 1: scan for the magic; a tail that is a prefix of the magic waits.
            if let start = Self.magicStart(in: buffer), start > 0 {
                counters.droppedBytes += UInt64(start)
                buffer.removeFirst(start)
            } else if Self.magicStart(in: buffer) == nil {
                let keep = Self.magicPrefixLength(atEndOf: buffer)
                counters.droppedBytes += UInt64(buffer.count - keep)
                buffer.removeFirst(buffer.count - keep)
                if keep == 0 { return nil }
                if timedOut(nowNs) { dropCandidate(byteTimeout: true); continue }
                return nil
            }
            // Step 2: the header.
            guard buffer.count >= AgentProtocol.headerLength else {
                if timedOut(nowNs) { dropCandidate(byteTimeout: true); continue }
                return nil
            }
            let header = Array(buffer[0..<AgentProtocol.headerLength])
            guard Array(header[0..<4]) == magic,
                  header.readLE(UInt32.self, at: 20) == AgentCRC32.checksum(header[0..<20]) else {
                counters.headerCRCErrors += 1
                dropCandidate()
                continue
            }
            // Step 3: fields protected by the header CRC.
            let version = header.readLE(UInt16.self, at: 4)
            let type = header.readLE(UInt16.self, at: 6)
            let seq = header.readLE(UInt32.self, at: 8)
            let length = Int(header.readLE(UInt32.self, at: 12))
            guard version != 0 else {
                counters.zeroVersion += 1
                dropCandidate()
                continue
            }
            guard length <= AgentProtocol.maxPayload, length <= receiveLimit else {
                counters.tooLarge += 1
                dropCandidate()
                // ERROR never answers another ERROR, including when the discarded frame uses a foreign version.
                if type == AgentFrameType.error.rawValue { continue }
                return .tooLarge(seq: seq, type: type, limit: UInt32(receiveLimit))
            }
            // Step 4: the payload.
            guard buffer.count >= AgentProtocol.headerLength + length else {
                if timedOut(nowNs) { dropCandidate(byteTimeout: true); continue }
                return nil
            }
            let payload = Array(buffer[AgentProtocol.headerLength..<(AgentProtocol.headerLength + length)])
            let expected = header.readLE(UInt32.self, at: 16)
            guard expected == (payload.isEmpty ? 0 : AgentCRC32.checksum(payload)) else {
                counters.payloadCRCErrors += 1
                dropCandidate()
                continue
            }
            buffer.removeFirst(AgentProtocol.headerLength + length)
            return .frame(AgentFrame(version: version, rawType: type, seq: seq, payload: payload))
        }
        return nil
    }

    /// Moves the `T_BYTE` reference by the time the machine was paused (the timers of section 6 stand still in a pause).
    mutating func shiftClock(by deltaNs: UInt64) { lastByteNs += deltaNs }

    /// Drops what is buffered (the guest side was reset); counters are kept.
    mutating func reset() {
        counters.droppedBytes += UInt64(buffer.count)
        buffer.removeAll()
    }

    private func timedOut(_ nowNs: UInt64) -> Bool { nowNs >= lastByteNs + Self.byteTimeoutNs }

    /// Drops the first byte of the candidate; scanning goes on from the next byte (section 7 steps 2 to 4).
    private mutating func dropCandidate(byteTimeout: Bool = false) {
        if byteTimeout { counters.byteTimeouts += 1 }
        counters.droppedBytes += 1
        buffer.removeFirst()
    }

    private static func magicStart(in bytes: [UInt8]) -> Int? {
        guard bytes.count >= 4 else { return nil }
        let magic = AgentProtocol.magic
        var index = 0
        while index + 4 <= bytes.count {
            if bytes[index] == magic[0], bytes[index + 1] == magic[1], bytes[index + 2] == magic[2], bytes[index + 3] == magic[3] {
                return index
            }
            index += 1
        }
        return nil
    }

    /// The length of the longest suffix of `bytes` (at most 3) that is a prefix of the magic.
    private static func magicPrefixLength(atEndOf bytes: [UInt8]) -> Int {
        let magic = AgentProtocol.magic
        for length in stride(from: min(3, bytes.count), through: 1, by: -1)
        where Array(bytes[(bytes.count - length)...]) == Array(magic[0..<length]) {
            return length
        }
        return 0
    }
}

// MARK: little-endian helpers

// File-private like the helper of FrameTransport.swift, so that the two never meet in one scope.
private extension Array where Element == UInt8 {
    mutating func appendLE<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.littleEndian) { append(contentsOf: $0) }
    }
}
