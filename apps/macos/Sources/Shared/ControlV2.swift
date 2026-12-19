import Darwin
import Foundation

// Encoding and decoding of control protocol v2 (protocols/control/CONTROL_PROTOCOL_V2.md, S11-04).
//
// Every integer is unsigned little-endian; there is no padding. The specification is the source of widths, offsets and limits;
// section numbers in the comments refer to it. This file knows nothing about VM state: the state machine lives in the VMHost
// (apps/vmhost/Sources/Lifecycle.swift). A structure violation is thrown as `ControlV2FatalError` (the connection is closed
// without a reply, section 11); a value violation of a well-formed frame is returned as `ControlV2ValueError` and answered by
// an ERROR frame on a live connection (sections 2, 6.1, 6.8).

public enum ControlV2 {
    public static let magic = Array("ODCP".utf8)
    public static let version: UInt16 = 2
    public static let headerLength = 16
    public static let maxFrameLength = 65_536
    public static let maxPayloadLength = 65_520
    /// Output queue of the VMHost (section 2): two maximum frames.
    public static let outputQueueLimit = 131_072
    /// `READY.profile` (section 4 item 3).
    public static let readyProfile: UInt32 = 2
    public static let configurePayloadLength = 1_588
    public static let maxDiskNameLength = 249
    public static let maxGuestNameLength = 64
    public static let maxErrorDetailLength = 256
    public static let diskSlotCount = 4
    public static let sharedFolderSlotCount = 8
    public static let requestRingSize = 64
    public static let statsIntervalMs = 1_000
}

/// Kinds of section 3. Values not listed are not defined.
public enum ControlV2Kind: UInt16 {
    case hello = 1
    case ready = 2
    case configure = 3
    case attachResource = 4
    case prepareDisk = 5
    case start = 6
    case pause = 7
    case resume = 8
    case stop = 9
    case shutdown = 10
    case query = 11
    case setClipboard = 12
    case cancelFileTransfer = 13
    /// Profile 128 only (apps INSTALL_MESSAGES.md section 2).
    case prepareInstall = 14
    /// Profile 128, manual mode only (INSTALL_MESSAGES.md section 2): no payload; valid in `stopped`.
    case finishInstall = 15
    case suspend = 40
    case save = 41
    case checkpoint = 42
    case restore = 43
    case ack = 64
    case state = 65
    case stateChanged = 66
    case progress = 67
    case stats = 68
    case clipboardChanged = 69
    case agentCapabilities = 70
    case fileTransferStatus = 71
    /// Profile 128 only (INSTALL_MESSAGES.md section 3).
    case installPhase = 72
    case error = 255

    /// True for kinds sent by the controlling process (to the VMHost).
    public var isRequest: Bool {
        switch self {
        case .ready, .ack, .state, .stateChanged, .progress, .stats, .clipboardChanged, .agentCapabilities, .fileTransferStatus, .installPhase, .error: return false
        default: return true
        }
    }

    /// True when the payload length of a frame of this kind may be `length` (section 3). `PREPARE_DISK` is checked against
    /// `name_len` when the payload is parsed.
    func acceptsPayloadLength(_ length: Int) -> Bool {
        switch self {
        case .hello, .query, .finishInstall, .suspend, .save, .checkpoint, .restore: return length == 0
        case .ready, .attachResource, .start, .pause, .resume, .stop, .shutdown, .cancelFileTransfer: return length == 8
        case .configure: return length == ControlV2.configurePayloadLength
        case .prepareDisk: return length >= 16 && length <= 16 + ControlV2.maxDiskNameLength
        case .setClipboard: return length >= 8 && length <= ControlV2.maxPayloadLength
        case .clipboardChanged: return length >= 8 && length <= 60_008
        case .agentCapabilities: return length == 8
        case .fileTransferStatus: return (28...283).contains(length)
        case .prepareInstall: return length >= ControlV2PrepareInstall.headerLength && length <= ControlV2PrepareInstall.maxPayloadLength
        case .installPhase: return length == 24
        case .ack, .state, .stateChanged: return length == 12
        case .progress: return length == 24
        case .stats: return length == 32
        case .error: return length >= 32 && length <= 32 + ControlV2.maxErrorDetailLength
        }
    }
}

/// States of section 7.1.
public enum ControlV2State: UInt32 {
    case stopped = 1
    case running = 2
    case paused = 3
    case shuttingDown = 4
    case failed = 5
}

/// Reasons of `STATE_CHANGED` (section 6.4); `PAUSE` and `RESUME` use the subsets of section 6.8.
public enum ControlV2Reason: UInt32 {
    case user = 1
    case systemSleep = 2
    case systemWake = 3
    case guestShutdown = 4
    case hostFailure = 5
    case diskSpace = 6
}

/// Codes of `ERROR` (section 12.1). The set is closed for the sender.
public enum ControlV2ErrorCode: UInt32, CaseIterable {
    case invalidState = 1
    case invalidConfig = 2
    case notConfigured = 3
    case unsupported = 4
    case unsupportedDurability = 5
    case unsupportedNoAgent = 6
    case busy = 7
    case lockChanged = 8
    case lockInvalid = 9
    case pauseTimeout = 10
    case shutdownTimeout = 11
    case hostMemoryExceeded = 12
    case diskImageUnavailable = 13
    case invalidName = 14
    case diskExists = 15
    case insufficientSpace = 16
    case invalidResource = 17
    case resourceConflict = 18
    case resourceLimit = 19
    case invalidArgument = 20
    case operationInProgress = 21
    case requestIDConflict = 22
    case requestIDStale = 23
    case ioError = 24
    case hostFailure = 25
    /// S11-22: the guest agent refused `SHUTDOWN` (`SHUTDOWN_ACK` status 1, 2, 4, or an agent `ERROR`); state `running`.
    case shutdownRefused = 26
    /// 27-31: profile 128 (INSTALL_MESSAGES.md section 5).
    case mediaInvalid = 27
    case installExists = 28
    case installFailed = 29
    case installNotPrepared = 30
    /// 31: `FINISH_INSTALL` found the target disk not installed (`aux0`: the check that failed).
    case installIncomplete = 31
}

/// Roles of `ATTACH_RESOURCE` (section 8).
public enum ControlV2Role: UInt16 {
    case bootMedia = 1
    case disk = 2
    case sharedFolderRoot = 3
    case dropFile = 4
}

/// A violation of the frame structure or of the order of the protocol: the connection is closed without a reply (section 11).
public enum ControlV2FatalError: Error, Equatable, CustomStringConvertible {
    case badMagic
    case badVersion(UInt16)
    case unknownKind(UInt16)
    case wrongDirection(UInt16)
    case badPayloadLength(kind: UInt16, length: UInt32)
    case nonZeroReserved(String)
    case structure(String)
    case requestIDZero
    case requestIDSkipped
    case helloExpected
    case helloRepeated
    case descriptor(String)
    case truncated

    public var description: String {
        switch self {
        case .badMagic: return "control v2: bad magic"
        case .badVersion(let value): return "control v2: protocol version \(value) is not 2"
        case .unknownKind(let value): return "control v2: unknown kind \(value)"
        case .wrongDirection(let value): return "control v2: kind \(value) is not valid in this direction"
        case .badPayloadLength(let kind, let length): return "control v2: payload length \(length) is invalid for kind \(kind)"
        case .nonZeroReserved(let what): return "control v2: reserved bytes are not zero (\(what))"
        case .structure(let what): return "control v2: invalid structure (\(what))"
        case .requestIDZero: return "control v2: request id 0 is not allowed here"
        case .requestIDSkipped: return "control v2: request id skips a value"
        case .helloExpected: return "control v2: the first frame is not HELLO"
        case .helloRepeated: return "control v2: repeated HELLO"
        case .descriptor(let what): return "control v2: descriptor violation (\(what))"
        case .truncated: return "control v2: connection closed inside a frame"
        }
    }
}

/// A value violation of a well-formed frame: an ERROR frame with this code answers it (state does not change).
public struct ControlV2ValueError: Error, Equatable {
    public var code: ControlV2ErrorCode
    public var aux0: UInt64
    public var aux1: UInt64
    public var detail: String

    public init(_ code: ControlV2ErrorCode, aux0: UInt64 = 0, aux1: UInt64 = 0, detail: String = "") {
        self.code = code
        self.aux0 = aux0
        self.aux1 = aux1
        self.detail = detail
    }
}

/// Payload of SET_CLIPBOARD and CLIPBOARD_CHANGED (CONTROL_PROTOCOL_V2 §6.9), matching guest agent v1 §5.5.
public struct ControlV2Clipboard: Equatable {
    public static let maxTextBytes = 60_000
    public var generation: UInt32
    public var text: [UInt8]

    public init(generation: UInt32, text: [UInt8]) {
        self.generation = generation
        self.text = text
    }

    public func encoded() -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.putLE(generation)
        bytes.putLE(UInt32(text.count))
        bytes.append(contentsOf: text)
        return bytes
    }

    /// A short/inconsistent payload is a structural frame violation; bounded text and scalar validity are request value checks.
    public static func parse(_ payload: [UInt8]) throws -> ControlV2Clipboard {
        guard payload.count >= 8 else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.setClipboard.rawValue, length: UInt32(payload.count))
        }
        let length = Int(payload.readLE(UInt32.self, at: 4))
        guard payload.count == 8 + length else {
            throw ControlV2FatalError.structure("clipboard text_len does not match payload length")
        }
        return ControlV2Clipboard(generation: payload.readLE(UInt32.self, at: 0), text: Array(payload[8...]))
    }

    public func validate() -> ControlV2ValueError? {
        guard generation != 0 else { return ControlV2ValueError(.invalidArgument, aux0: 0, detail: "clipboard generation") }
        guard text.count <= Self.maxTextBytes else {
            return ControlV2ValueError(.invalidArgument, aux0: 4, detail: "clipboard text exceeds 60000 bytes")
        }
        guard !text.contains(0), String(bytes: text, encoding: .utf8) != nil else {
            return ControlV2ValueError(.invalidArgument, aux0: 8, detail: "clipboard text must be UTF-8 without NUL")
        }
        return nil
    }
}

// MARK: little-endian helpers

fileprivate extension Array where Element == UInt8 {
    mutating func putLE<T: FixedWidthInteger>(_ value: T) {
        var little = value.littleEndian
        Swift.withUnsafeBytes(of: &little) { append(contentsOf: $0) }
    }

    mutating func putZeros(_ count: Int) { append(contentsOf: [UInt8](repeating: 0, count: count)) }

    func isZero(_ range: Range<Int>) -> Bool { self[range].allSatisfy { $0 == 0 } }
}

// MARK: frame

public struct ControlV2Frame: Equatable {
    public var kind: ControlV2Kind
    public var requestID: UInt32
    public var payload: [UInt8]

    public init(kind: ControlV2Kind, requestID: UInt32, payload: [UInt8] = []) {
        self.kind = kind
        self.requestID = requestID
        self.payload = payload
    }

    public init(request: ControlV2Request, requestID: UInt32) {
        self.init(kind: request.kind, requestID: requestID, payload: request.payload())
    }

    public init(response: ControlV2Response, requestID: UInt32) {
        self.init(kind: response.kind, requestID: requestID, payload: response.payload())
    }

    /// Header (16 bytes) and payload. A payload above 65 520 bytes is a programming error of the caller.
    public func encoded() -> [UInt8] {
        precondition(payload.count <= ControlV2.maxPayloadLength, "control v2 payload exceeds 65520 bytes")
        var bytes = ControlV2.magic
        bytes.putLE(ControlV2.version)
        bytes.putLE(kind.rawValue)
        bytes.putLE(requestID)
        bytes.putLE(UInt32(payload.count))
        bytes.append(contentsOf: payload)
        return bytes
    }
}

/// Which side of the connection reads: it fixes the kinds that may arrive (section 3).
public enum ControlV2Direction {
    /// The VMHost reads requests.
    case towardHost
    /// The controlling process reads responses and events.
    case towardController
}

/// One decoded frame and the descriptor that arrived with its first byte (only `ATTACH_RESOURCE`, section 8).
public struct ControlV2Received {
    public var frame: ControlV2Frame
    public var descriptor: Int32?

    public init(frame: ControlV2Frame, descriptor: Int32? = nil) {
        self.frame = frame
        self.descriptor = descriptor
    }
}

/// Incremental reader. The header is validated completely before the payload is stored; partial reads are expected.
/// Complete frames that arrived before a fatal error are still delivered, then `nextFrame()` throws.
public struct ControlV2Decoder {
    private let direction: ControlV2Direction
    private var buffer: [UInt8] = []
    private var pending: [ControlV2Received] = []
    private var heldDescriptor: Int32?
    private var fatal: ControlV2FatalError?
    private var cursor = 0

    public init(direction: ControlV2Direction = .towardHost) {
        self.direction = direction
    }

    /// Bytes of an incomplete frame; EOF while this is non-zero is a truncated frame (section 11).
    public var bufferedPartialBytes: Int { buffer.count - cursor }

    public var hasPendingFrames: Bool { !pending.isEmpty || fatal != nil }

    /// `descriptor` (already `FD_CLOEXEC`) is owned by the decoder from this call on: it is delivered with the frame that starts
    /// at the first byte of `bytes`, or closed when that is a violation.
    public mutating func append(_ bytes: [UInt8], descriptor: Int32? = nil) {
        if let descriptor {
            if fatal != nil {
                Darwin.close(descriptor)
            } else if bufferedPartialBytes != 0 || heldDescriptor != nil {
                Darwin.close(descriptor)
                fail(.descriptor("a descriptor arrived where no frame starts"))
            } else {
                heldDescriptor = descriptor
            }
        }
        guard fatal == nil else { return }
        buffer.append(contentsOf: bytes)
        parse()
    }

    /// The next complete frame, nil when more bytes are needed, a throw once the stream is broken and the frames before are consumed.
    public mutating func nextFrame() throws -> ControlV2Received? {
        if !pending.isEmpty { return pending.removeFirst() }
        if let fatal { throw fatal }
        return nil
    }

    /// Call at EOF between reads: a frame in progress is a truncated frame.
    public mutating func endOfStream() throws {
        if let fatal { throw fatal }
        if bufferedPartialBytes != 0 { throw ControlV2FatalError.truncated }
        if let held = heldDescriptor {
            Darwin.close(held)
            heldDescriptor = nil
        }
    }

    /// Closes a descriptor that no frame has claimed. Used at teardown.
    public mutating func discard() {
        if let held = heldDescriptor {
            Darwin.close(held)
            heldDescriptor = nil
        }
        for item in pending { if let descriptor = item.descriptor { Darwin.close(descriptor) } }
        pending.removeAll()
    }

    private mutating func fail(_ error: ControlV2FatalError) {
        fatal = error
        if let held = heldDescriptor {
            Darwin.close(held)
            heldDescriptor = nil
        }
    }

    private mutating func parse() {
        while fatal == nil {
            let available = buffer.count - cursor
            guard available >= ControlV2.headerLength else { break }
            let header = Array(buffer[cursor..<(cursor + ControlV2.headerLength)])
            guard Array(header[0..<4]) == ControlV2.magic else { return fail(.badMagic) }
            let version = header.readLE(UInt16.self, at: 4)
            guard version == ControlV2.version else { return fail(.badVersion(version)) }
            let rawKind = header.readLE(UInt16.self, at: 6)
            guard let kind = ControlV2Kind(rawValue: rawKind) else { return fail(.unknownKind(rawKind)) }
            guard kind.isRequest == (direction == .towardHost) else { return fail(.wrongDirection(rawKind)) }
            let requestID = header.readLE(UInt32.self, at: 8)
            let length = header.readLE(UInt32.self, at: 12)
            guard length <= UInt32(ControlV2.maxPayloadLength), kind.acceptsPayloadLength(Int(length)) else {
                return fail(.badPayloadLength(kind: rawKind, length: length))
            }
            guard available >= ControlV2.headerLength + Int(length) else { break }
            let start = cursor + ControlV2.headerLength
            let payload = Array(buffer[start..<(start + Int(length))])
            cursor = start + Int(length)
            var descriptor: Int32?
            if let held = heldDescriptor {
                heldDescriptor = nil
                if kind == .attachResource {
                    descriptor = held
                } else {
                    Darwin.close(held)
                    return fail(.descriptor("a descriptor arrived with a frame that is not ATTACH_RESOURCE"))
                }
            } else if kind == .attachResource {
                return fail(.descriptor("ATTACH_RESOURCE without a descriptor"))
            }
            pending.append(ControlV2Received(frame: ControlV2Frame(kind: kind, requestID: requestID, payload: payload),
                                             descriptor: descriptor))
        }
        if cursor > 0 {
            buffer.removeSubrange(0..<cursor)
            cursor = 0
        }
    }
}

// MARK: names (sections 2, 6.1, 9)

public enum ControlV2Names {
    /// Rules of an image name inside `disks/` (VM_BUNDLE 3.3, section 6.1): valid UTF-8, 1...249 bytes, not `.` or `..`, no `/`,
    /// NUL or control characters U+0000-U+001F, U+007F.
    public static func isValidDiskName(_ bytes: [UInt8]) -> Bool {
        guard (1...ControlV2.maxDiskNameLength).contains(bytes.count) else { return false }
        guard bytes != [0x2E], bytes != [0x2E, 0x2E] else { return false }
        guard bytes.allSatisfy({ $0 >= 0x20 && $0 != 0x7F && $0 != 0x2F }) else { return false }
        return String(bytes: bytes, encoding: .utf8) != nil
    }

    /// Rules of `guest_name` (VM_BUNDLE 3.3): valid UTF-8, 1...64 bytes, no `/`, `\`, `:`, NUL, control characters.
    public static func isValidGuestName(_ bytes: [UInt8]) -> Bool {
        guard (1...ControlV2.maxGuestNameLength).contains(bytes.count) else { return false }
        guard bytes.allSatisfy({ $0 >= 0x20 && $0 != 0x7F && $0 != 0x2F && $0 != 0x5C && $0 != 0x3A }) else { return false }
        return String(bytes: bytes, encoding: .utf8) != nil
    }
}

// MARK: CONFIGURE (section 6.1)

public struct ControlV2Configure: Equatable {
    /// Explicit S10-16 test-only VMHost fixture profile. Never offered by the app picker.
    public static let stage10FirmwareOwnerTestProfile: UInt32 = 16
    /// Explicit S11-23 VMHost CLI fixture profile. Never offered by the app picker or accepted by default.
    public static let stage11AgentProbeTestProfile: UInt32 = 32
    /// Profile `windows-x64` (ADR-0034, INSTALL_MESSAGES.md): the first non-test profile. A VMHost accepts it only with the `od-runner`
    /// helper (`--windows-helper`, or `Contents/Helpers/od-runner` next to it), so `validate` takes it only with `allowWindowsX64`.
    public static let windowsX64Profile: UInt32 = 128

    public struct Disk: Equatable {
        /// `1` image inside the bundle (by name), `2` image outside the bundle (descriptor, role `disk`).
        public var source: UInt8
        /// `1` raw.
        public var format: UInt8
        public var writable: UInt8
        /// Bytes of `name`; kept as sent so a wrong length is visible to `validate()`.
        public var nameLength: UInt8
        public var name: [UInt8]

        public init(source: UInt8 = 1, format: UInt8 = 1, writable: UInt8 = 1, name: [UInt8]) {
            self.source = source
            self.format = format
            self.writable = writable
            self.nameLength = UInt8(truncatingIfNeeded: name.count)
            self.name = name
        }

        init(source: UInt8, format: UInt8, writable: UInt8, nameLength: UInt8, name: [UInt8]) {
            self.source = source
            self.format = format
            self.writable = writable
            self.nameLength = nameLength
            self.name = name
        }
    }

    public struct SharedFolder: Equatable {
        public var readOnly: UInt8
        public var guestName: [UInt8]

        public init(readOnly: UInt8 = 1, guestName: [UInt8]) {
            self.readOnly = readOnly
            self.guestName = guestName
        }
    }

    public var machineProfile: UInt32
    public var memoryMiB: UInt32
    public var vcpuCount: UInt16
    public var displayScreens: UInt16
    public var network: UInt8
    public var audio: UInt8
    public var clipboardSync: UInt8
    public var bootMedia: UInt8
    public var disks: [Disk]
    public var sharedFolders: [SharedFolder]

    public init(
        machineProfile: UInt32 = 1, memoryMiB: UInt32 = 4096, vcpuCount: UInt16 = 1, displayScreens: UInt16 = 1,
        network: UInt8 = 0, audio: UInt8 = 0, clipboardSync: UInt8 = 0, bootMedia: UInt8 = 0,
        disks: [Disk] = [], sharedFolders: [SharedFolder] = []
    ) {
        self.machineProfile = machineProfile
        self.memoryMiB = memoryMiB
        self.vcpuCount = vcpuCount
        self.displayScreens = displayScreens
        self.network = network
        self.audio = audio
        self.clipboardSync = clipboardSync
        self.bootMedia = bootMedia
        self.disks = disks
        self.sharedFolders = sharedFolders
    }

    static let disksOffset = 20
    static let diskSlotLength = 256
    static let sharedFoldersOffset = 1_044
    static let sharedFolderSlotLength = 68

    /// `disk_count > 0`: a machine with a disk (bit 1 of `STATE.flags`; `START`/`STOP` answer `unsupported_durability`).
    public var hasDisks: Bool { !disks.isEmpty }

    public func encoded() -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.putLE(machineProfile)
        bytes.putLE(memoryMiB)
        bytes.putLE(vcpuCount)
        bytes.putLE(displayScreens)
        bytes.append(network)
        bytes.append(audio)
        bytes.append(clipboardSync)
        bytes.append(bootMedia)
        bytes.append(UInt8(truncatingIfNeeded: disks.count))
        bytes.append(UInt8(truncatingIfNeeded: sharedFolders.count))
        bytes.putZeros(2)
        for index in 0..<ControlV2.diskSlotCount {
            var slot = [UInt8](repeating: 0, count: Self.diskSlotLength)
            if index < disks.count {
                let disk = disks[index]
                slot[0] = disk.source
                slot[1] = disk.format
                slot[2] = disk.writable
                slot[3] = disk.nameLength
                for (offset, byte) in disk.name.prefix(252).enumerated() { slot[4 + offset] = byte }
            }
            bytes.append(contentsOf: slot)
        }
        for index in 0..<ControlV2.sharedFolderSlotCount {
            var slot = [UInt8](repeating: 0, count: Self.sharedFolderSlotLength)
            if index < sharedFolders.count {
                let folder = sharedFolders[index]
                slot[0] = folder.readOnly
                slot[1] = UInt8(truncatingIfNeeded: folder.guestName.count)
                for (offset, byte) in folder.guestName.prefix(64).enumerated() { slot[4 + offset] = byte }
            }
            bytes.append(contentsOf: slot)
        }
        return bytes
    }

    /// Structure only (section 11 list): length, reserved, counts, unused slots, tails of names. Values are not judged here.
    public static func parse(_ payload: [UInt8]) throws -> ControlV2Configure {
        guard payload.count == ControlV2.configurePayloadLength else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.configure.rawValue, length: UInt32(payload.count))
        }
        guard payload.isZero(18..<20) else { throw ControlV2FatalError.nonZeroReserved("CONFIGURE offset 18") }
        let diskCount = Int(payload[16])
        let folderCount = Int(payload[17])
        guard diskCount <= ControlV2.diskSlotCount else { throw ControlV2FatalError.structure("disk_count \(diskCount)") }
        guard folderCount <= ControlV2.sharedFolderSlotCount else {
            throw ControlV2FatalError.structure("shared_folder_count \(folderCount)")
        }
        var disks: [Disk] = []
        for index in 0..<ControlV2.diskSlotCount {
            let base = disksOffset + index * diskSlotLength
            let slot = base..<(base + diskSlotLength)
            if index >= diskCount {
                guard payload.isZero(slot) else { throw ControlV2FatalError.structure("unused disk slot \(index) is not zero") }
                continue
            }
            let nameLength = Int(payload[base + 3])
            guard nameLength <= ControlV2.maxDiskNameLength else {
                throw ControlV2FatalError.structure("disk slot \(index) name_len \(nameLength)")
            }
            guard payload.isZero((base + 4 + nameLength)..<(base + diskSlotLength)) else {
                throw ControlV2FatalError.structure("disk slot \(index) name tail is not zero")
            }
            disks.append(Disk(source: payload[base], format: payload[base + 1], writable: payload[base + 2],
                              nameLength: payload[base + 3], name: Array(payload[(base + 4)..<(base + 4 + nameLength)])))
        }
        var folders: [SharedFolder] = []
        for index in 0..<ControlV2.sharedFolderSlotCount {
            let base = sharedFoldersOffset + index * sharedFolderSlotLength
            let slot = base..<(base + sharedFolderSlotLength)
            if index >= folderCount {
                guard payload.isZero(slot) else { throw ControlV2FatalError.structure("unused shared folder slot \(index) is not zero") }
                continue
            }
            let nameLength = Int(payload[base + 1])
            guard nameLength <= ControlV2.maxGuestNameLength else {
                throw ControlV2FatalError.structure("shared folder slot \(index) guest_name_len \(nameLength)")
            }
            guard payload.isZero((base + 2)..<(base + 4)) else {
                throw ControlV2FatalError.nonZeroReserved("shared folder slot \(index)")
            }
            guard payload.isZero((base + 4 + nameLength)..<(base + sharedFolderSlotLength)) else {
                throw ControlV2FatalError.structure("shared folder slot \(index) name tail is not zero")
            }
            folders.append(SharedFolder(readOnly: payload[base], guestName: Array(payload[(base + 4)..<(base + 4 + nameLength)])))
        }
        return ControlV2Configure(
            machineProfile: payload.readLE(UInt32.self, at: 0), memoryMiB: payload.readLE(UInt32.self, at: 4),
            vcpuCount: payload.readLE(UInt16.self, at: 8), displayScreens: payload.readLE(UInt16.self, at: 10),
            network: payload[12], audio: payload[13], clipboardSync: payload[14], bootMedia: payload[15],
            disks: disks, sharedFolders: folders)
    }

    /// Values of section 6.1 in order of ascending payload offset; the first violation answers. nil = valid.
    /// `invalid_name` for a disk name, `invalid_config` for everything else; `aux0` is the payload offset of the field.
    public func validate(allowStage11AgentProbe: Bool = false, allowWindowsX64: Bool = false) -> ControlV2ValueError? {
        func config(_ offset: Int, _ what: String) -> ControlV2ValueError {
            ControlV2ValueError(.invalidConfig, aux0: UInt64(offset), detail: what)
        }
        if allowWindowsX64, machineProfile == Self.windowsX64Profile { return validateWindowsX64() }
        guard machineProfile == 1 || machineProfile == 4 || machineProfile == 8 ||
                machineProfile == Self.stage10FirmwareOwnerTestProfile ||
                (allowStage11AgentProbe && machineProfile == Self.stage11AgentProbeTestProfile) else {
            return config(0, "machine_profile")
        }
        guard (256...65_536).contains(memoryMiB) else { return config(4, "memory_mib") }
        guard (1...32).contains(vcpuCount), vcpuCount == 1 else { return config(8, "vcpu_count") }
        let expectedScreens: UInt16 = machineProfile == 4 ? 2 : 1
        guard displayScreens == expectedScreens else { return config(10, "display_screens") }
        guard network <= 1 else { return config(12, "network") }
        guard audio <= 1 else { return config(13, "audio") }
        guard clipboardSync <= 1 else { return config(14, "clipboard_sync") }
        guard bootMedia <= 1 else { return config(15, "boot_media") }
        for (index, disk) in disks.enumerated() {
            let base = Self.disksOffset + index * Self.diskSlotLength
            guard disk.source == 1 || disk.source == 2 else { return config(base, "disk source") }
            guard disk.format == 1 else { return config(base + 1, "disk format") }
            guard disk.writable <= 1 else { return config(base + 2, "disk writable") }
            if disk.source == 2 {
                guard disk.nameLength == 0 else { return config(base + 3, "disk outside the bundle has a name") }
                continue
            }
            guard ControlV2Names.isValidDiskName(disk.name) else {
                return ControlV2ValueError(.invalidName, aux0: UInt64(base + 4), detail: "disk name")
            }
            for earlier in disks[..<index] where earlier.source == 1 && earlier.name == disk.name {
                return config(base + 4, "duplicate disk name")
            }
        }
        var guestNameKeys = Set<[UInt8]>()
        for (index, folder) in sharedFolders.enumerated() {
            let base = Self.sharedFoldersOffset + index * Self.sharedFolderSlotLength
            guard folder.readOnly <= 1 else { return config(base, "shared folder read_only") }
            guard ControlV2Names.isValidGuestName(folder.guestName) else { return config(base + 4, "guest_name") }
            guard let key = GuestNameKeyV1.make(folder.guestName), guestNameKeys.insert(key).inserted else {
                return config(base + 4, "duplicate guest_name")
            }
        }
        return nil
    }

    /// Profile 128 (INSTALL_MESSAGES.md section 6): 4096...65536 MiB, two or four vCPUs, one screen, optional NAT, no audio, clipboard or shared
    /// folders, a system image and up to three data images inside the bundle, `boot_media` 0 or 1. The first violation answers; `aux0` is the offset.
    func validateWindowsX64() -> ControlV2ValueError? {
        func config(_ offset: Int, _ what: String) -> ControlV2ValueError {
            ControlV2ValueError(.invalidConfig, aux0: UInt64(offset), detail: what)
        }
        guard (4_096...65_536).contains(memoryMiB) else { return config(4, "memory_mib") }
        guard vcpuCount == 2 || vcpuCount == 4 else { return config(8, "vcpu_count") }
        guard displayScreens == 1 else { return config(10, "display_screens") }
        guard network <= 1 else { return config(12, "network") }
        guard audio == 0 else { return config(13, "audio") }
        guard clipboardSync == 0 else { return config(14, "clipboard_sync") }
        guard bootMedia <= 1 else { return config(15, "boot_media") }
        guard (1...BundleConfigLimits.maxDisks).contains(disks.count) else { return config(16, "disk_count") }
        guard sharedFolders.isEmpty else { return config(17, "shared_folder_count") }
        var seen = Set<[UInt8]>()
        for (index, disk) in disks.enumerated() {
            let base = Self.disksOffset + index * Self.diskSlotLength
            guard disk.source == 1 else { return config(base, "disk source") }
            guard disk.format == 1 else { return config(base + 1, "disk format") }
            guard disk.writable == 1 else { return config(base + 2, "disk writable") }
            guard ControlV2Names.isValidDiskName(disk.name), let name = String(bytes: disk.name, encoding: .utf8),
                  (index == 0 ? name == BundleConfigLimits.windowsDiskName : BundleConfigLimits.isWindowsDataDiskName(name)) else {
                return ControlV2ValueError(.invalidName, aux0: UInt64(base + 4), detail: "disk name")
            }
            guard seen.insert(disk.name).inserted else { return config(base + 4, "duplicate disk name") }
        }
        return nil
    }
}

// MARK: ATTACH_RESOURCE (section 8), PREPARE_DISK (section 9)

public struct ControlV2Attach: Equatable {
    /// Raw role: values outside `ControlV2Role` are answered `invalid_resource`.
    public var role: UInt16
    public var index: UInt16
    public var fileStatusEvents: Bool = false

    public init(role: UInt16, index: UInt16) {
        self.role = role
        self.index = index
    }

    public init(role: ControlV2Role, index: UInt16 = 0) {
        self.init(role: role.rawValue, index: index)
    }

    public func encoded() -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.putLE(role)
        bytes.putLE(index)
        bytes.putLE(UInt32(fileStatusEvents ? 1 : 0))
        return bytes
    }

    public static func parse(_ payload: [UInt8]) throws -> ControlV2Attach {
        guard payload.count == 8 else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.attachResource.rawValue, length: UInt32(payload.count))
        }
        let flags = payload.readLE(UInt32.self, at: 4)
        let role = payload.readLE(UInt16.self, at: 0)
        guard flags == 0 || (flags == 1 && role == ControlV2Role.dropFile.rawValue) else {
            throw ControlV2FatalError.nonZeroReserved("ATTACH_RESOURCE")
        }
        var attach = ControlV2Attach(role: role, index: payload.readLE(UInt16.self, at: 2))
        attach.fileStatusEvents = flags == 1
        return attach
    }
}

public struct ControlV2PrepareDisk: Equatable {
    public var format: UInt16
    public var capacityBytes: UInt64
    public var name: [UInt8]

    public init(format: UInt16 = 1, capacityBytes: UInt64, name: [UInt8]) {
        self.format = format
        self.capacityBytes = capacityBytes
        self.name = name
    }

    public func encoded() -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.putLE(format)
        bytes.putLE(UInt16(truncatingIfNeeded: name.count))
        bytes.putZeros(4)
        bytes.putLE(capacityBytes)
        bytes.append(contentsOf: name)
        return bytes
    }

    public static func parse(_ payload: [UInt8]) throws -> ControlV2PrepareDisk {
        guard payload.count >= 16 else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.prepareDisk.rawValue, length: UInt32(payload.count))
        }
        let nameLength = Int(payload.readLE(UInt16.self, at: 2))
        guard nameLength <= ControlV2.maxDiskNameLength, payload.count == 16 + nameLength else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.prepareDisk.rawValue, length: UInt32(payload.count))
        }
        guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("PREPARE_DISK") }
        return ControlV2PrepareDisk(format: payload.readLE(UInt16.self, at: 0), capacityBytes: payload.readLE(UInt64.self, at: 8),
                                    name: Array(payload[16...]))
    }

    /// Section 9: `format` other than `raw` and a zero capacity are `invalid_argument`; a name that breaks the rules is `invalid_name`.
    public func validate() -> ControlV2ValueError? {
        if format != 1 { return ControlV2ValueError(.invalidArgument, aux0: 0, detail: "format") }
        if capacityBytes == 0 { return ControlV2ValueError(.invalidArgument, aux0: 8, detail: "capacity_bytes") }
        if !ControlV2Names.isValidDiskName(name) { return ControlV2ValueError(.invalidName, aux0: 0, detail: "disk name") }
        return nil
    }
}

// MARK: requests

public enum ControlV2Request: Equatable {
    case hello
    case configure(ControlV2Configure)
    case attachResource(ControlV2Attach)
    case prepareDisk(ControlV2PrepareDisk)
    /// Profile 128 (INSTALL_MESSAGES.md 2, 8). A VMHost without the slice-6 messages answers both kinds with a fatal `wrongDirection`.
    case prepareInstall(ControlV2PrepareInstall)
    case finishInstall
    case start(operationID: UInt64)
    /// Raw `reason`: a value outside section 6.8 is answered `invalid_argument` by the state machine.
    case pause(reason: UInt32)
    case resume(reason: UInt32)
    case stop(operationID: UInt64)
    case shutdown(operationID: UInt64)
    case query
    case setClipboard(ControlV2Clipboard)
    case cancelFileTransfer(attachID: UInt32)
    /// `SUSPEND`, `SAVE`, `CHECKPOINT`, `RESTORE`: only the kind (40...43).
    case reservedStage9(ControlV2Kind)

    public var kind: ControlV2Kind {
        switch self {
        case .hello: return .hello
        case .configure: return .configure
        case .attachResource: return .attachResource
        case .prepareDisk: return .prepareDisk
        case .prepareInstall: return .prepareInstall
        case .finishInstall: return .finishInstall
        case .start: return .start
        case .pause: return .pause
        case .resume: return .resume
        case .stop: return .stop
        case .shutdown: return .shutdown
        case .query: return .query
        case .setClipboard: return .setClipboard
        case .cancelFileTransfer: return .cancelFileTransfer
        case .reservedStage9(let kind): return kind
        }
    }

    public func payload() -> [UInt8] {
        var bytes: [UInt8] = []
        switch self {
        case .hello, .query, .finishInstall, .reservedStage9: break
        case .prepareInstall(let value):
            // For tests and for the VMHost side only: the client refuses to send this case (`ControlClientV2.send`), because a frame
            // built here is not wiped after the write. The intermediate frame is wiped; the returned payload holds the password.
            // The payload only: the frame of `encodedFrame` carries the 16 bytes of the header too.
            var frame = value.encodedFrame(requestID: 0)
            bytes = Array(frame[ControlV2.headerLength...])
            wipeControlBytes(&frame)
        case .configure(let value): bytes = value.encoded()
        case .attachResource(let value): bytes = value.encoded()
        case .prepareDisk(let value): bytes = value.encoded()
        case .start(let id), .stop(let id), .shutdown(let id): bytes.putLE(id)
        case .pause(let reason), .resume(let reason):
            bytes.putLE(reason)
            bytes.putZeros(4)
        case .setClipboard(let value): bytes = value.encoded()
        case .cancelFileTransfer(let id): bytes.putLE(id); bytes.putZeros(4)
        }
        return bytes
    }

    /// Structure of one request frame (section 11). A frame made by hand may have a payload of any length, so the length is
    /// checked against the kind first: the readers below never see a short payload.
    public static func parse(_ frame: ControlV2Frame) throws -> ControlV2Request {
        let payload = frame.payload
        guard frame.kind.acceptsPayloadLength(payload.count) else {
            throw ControlV2FatalError.badPayloadLength(kind: frame.kind.rawValue, length: UInt32(payload.count))
        }
        switch frame.kind {
        case .hello: return .hello
        case .configure: return .configure(try ControlV2Configure.parse(payload))
        case .attachResource: return .attachResource(try ControlV2Attach.parse(payload))
        case .prepareDisk: return .prepareDisk(try ControlV2PrepareDisk.parse(payload))
        case .prepareInstall: return .prepareInstall(try ControlV2PrepareInstall.parse(payload))
        case .finishInstall: return .finishInstall
        case .start: return .start(operationID: payload.readLE(UInt64.self, at: 0))
        case .stop: return .stop(operationID: payload.readLE(UInt64.self, at: 0))
        case .shutdown: return .shutdown(operationID: payload.readLE(UInt64.self, at: 0))
        case .pause, .resume:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("PAUSE/RESUME") }
            let reason = payload.readLE(UInt32.self, at: 0)
            return frame.kind == .pause ? .pause(reason: reason) : .resume(reason: reason)
        case .query: return .query
        case .setClipboard: return .setClipboard(try ControlV2Clipboard.parse(payload))
        case .cancelFileTransfer:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("CANCEL_FILE_TRANSFER") }
            return .cancelFileTransfer(attachID: payload.readLE(UInt32.self, at: 0))
        case .suspend, .save, .checkpoint, .restore: return .reservedStage9(frame.kind)
        default: throw ControlV2FatalError.wrongDirection(frame.kind.rawValue)
        }
    }
}

// MARK: responses and events

/// `ACK` (section 6.2).
public struct ControlV2Ack: Equatable {
    public static let codeOK: UInt32 = 0
    public static let codeInProgress: UInt32 = 1
    public static let flagReplayed: UInt16 = 1

    public var code: UInt32
    public var ackedKind: UInt16
    public var flags: UInt16
    public var state: UInt32

    public init(code: UInt32 = ControlV2Ack.codeOK, ackedKind: UInt16, flags: UInt16 = 0, state: UInt32) {
        self.code = code
        self.ackedKind = ackedKind
        self.flags = flags
        self.state = state
    }

    public var replayed: Bool { flags & Self.flagReplayed != 0 }
}

/// `STATE` (section 6.3).
public struct ControlV2StateReport: Equatable {
    public static let flagConfigured: UInt32 = 1
    public static let flagDisksNonEmpty: UInt32 = 2

    public var state: UInt32
    public var flags: UInt32
    public var lastReason: UInt32

    public init(state: UInt32, flags: UInt32, lastReason: UInt32) {
        self.state = state
        self.flags = flags
        self.lastReason = lastReason
    }
}

/// `STATS` (section 6.6).
public struct ControlV2Stats: Equatable {
    public var state: UInt32
    public var pollCount: UInt64
    public var framesPublished: UInt64
    public var rssBytes: UInt64

    public init(state: UInt32, pollCount: UInt64, framesPublished: UInt64, rssBytes: UInt64) {
        self.state = state
        self.pollCount = pollCount
        self.framesPublished = framesPublished
        self.rssBytes = rssBytes
    }
}

/// `ERROR` (section 6.7).
public struct ControlV2ErrorReport: Equatable {
    public static let flagReplayed: UInt16 = 1
    public static let flagFatal: UInt16 = 2

    /// Raw code: a receiver shows a code outside `ControlV2ErrorCode` as an unknown error (section 6.7).
    public var code: UInt32
    public var failedKind: UInt16
    public var flags: UInt16
    public var state: UInt32
    public var aux0: UInt64
    public var aux1: UInt64
    /// UTF-8 text for the log, at most 256 bytes; never a path outside the bundle.
    public var detail: [UInt8]

    public init(code: UInt32, failedKind: UInt16, flags: UInt16 = 0, state: UInt32, aux0: UInt64 = 0, aux1: UInt64 = 0,
                detail: [UInt8] = []) {
        self.code = code
        self.failedKind = failedKind
        self.flags = flags
        self.state = state
        self.aux0 = aux0
        self.aux1 = aux1
        self.detail = detail
    }

    public init(code: ControlV2ErrorCode, failedKind: UInt16, flags: UInt16 = 0, state: UInt32, aux0: UInt64 = 0,
                aux1: UInt64 = 0, detail: String = "") {
        self.init(code: code.rawValue, failedKind: failedKind, flags: flags, state: state, aux0: aux0, aux1: aux1,
                  detail: Self.truncatedDetail(detail))
    }

    public var replayed: Bool { flags & Self.flagReplayed != 0 }
    public var fatal: Bool { flags & Self.flagFatal != 0 }

    /// At most 256 bytes, cut on a character boundary (section 2).
    public static func truncatedDetail(_ text: String) -> [UInt8] {
        var bytes = Array(text.utf8)
        if bytes.count > ControlV2.maxErrorDetailLength {
            var end = ControlV2.maxErrorDetailLength
            while end > 0, bytes[end] & 0xC0 == 0x80 { end -= 1 }
            bytes = Array(bytes[..<end])
        }
        return bytes
    }
}

public struct ControlV2FileTransferStatus: Equatable {
    public var attachID: UInt32
    public var status: UInt16
    public var guestStatus: UInt16
    public var completed: UInt64
    public var total: UInt64
    public var name: String

    public init(attachID: UInt32, status: UInt16, guestStatus: UInt16 = 0,
                completed: UInt64 = 0, total: UInt64 = 0, name: String = "") {
        self.attachID = attachID; self.status = status; self.guestStatus = guestStatus
        self.completed = completed; self.total = total; self.name = name
    }

    public var isTerminal: Bool { status >= 16 }
    public var isValid: Bool {
        guard attachID != 0, [1, 2, 3, 16, 17, 18, 19, 20, 21, 22].contains(status), completed <= total,
              total <= 16 * 1024 * 1024 else { return false }
        if status == 18 || status == 19 {
            guard guestStatus != 0 else { return false }
        } else if guestStatus != 0 { return false }
        if status == 1 || status == 17 {
            guard completed == 0 && total == 0 else { return false }
        }
        if status == 3 || status == 16 {
            guard completed == total else { return false }
        }
        if status == 16 {
            let bytes = Array(name.utf8)
            guard (1...255).contains(bytes.count), name != ".", name != "..", name.last != ".", name.last != " " else { return false }
            return name.unicodeScalars.allSatisfy { $0.value > 31 && $0.value != 127 && $0.value != 47 && $0.value != 92 && $0.value != 58 }
        }
        return name.isEmpty
    }
}

public enum ControlV2Response: Equatable {
    case ready(profile: UInt32)
    case ack(ControlV2Ack)
    case state(ControlV2StateReport)
    case stateChanged(from: UInt32, to: UInt32, reason: UInt32)
    case progress(requestKind: UInt32, completed: UInt64, total: UInt64)
    case stats(ControlV2Stats)
    case clipboardChanged([UInt8])
    case agentCapabilities(UInt32)
    case fileTransferStatus(ControlV2FileTransferStatus)
    case installPhase(ControlV2InstallPhase)
    case error(ControlV2ErrorReport)

    public var kind: ControlV2Kind {
        switch self {
        case .ready: return .ready
        case .ack: return .ack
        case .state: return .state
        case .stateChanged: return .stateChanged
        case .progress: return .progress
        case .stats: return .stats
        case .clipboardChanged: return .clipboardChanged
        case .agentCapabilities: return .agentCapabilities
        case .fileTransferStatus: return .fileTransferStatus
        case .installPhase: return .installPhase
        case .error: return .error
        }
    }

    public func payload() -> [UInt8] {
        var bytes: [UInt8] = []
        switch self {
        case .ready(let profile):
            bytes.putLE(profile)
            bytes.putZeros(4)
        case .ack(let value):
            bytes.putLE(value.code)
            bytes.putLE(value.ackedKind)
            bytes.putLE(value.flags)
            bytes.putLE(value.state)
        case .state(let value):
            bytes.putLE(value.state)
            bytes.putLE(value.flags)
            bytes.putLE(value.lastReason)
        case .stateChanged(let from, let to, let reason):
            bytes.putLE(from)
            bytes.putLE(to)
            bytes.putLE(reason)
        case .progress(let requestKind, let completed, let total):
            bytes.putLE(requestKind)
            bytes.putZeros(4)
            bytes.putLE(completed)
            bytes.putLE(total)
        case .stats(let value):
            bytes.putLE(value.state)
            bytes.putZeros(4)
            bytes.putLE(value.pollCount)
            bytes.putLE(value.framesPublished)
            bytes.putLE(value.rssBytes)
        case .clipboardChanged(let value):
            bytes = value
        case .agentCapabilities(let enabledBits):
            bytes.putLE(enabledBits)
            bytes.putZeros(4)
        case .fileTransferStatus(let value):
            bytes.putLE(value.attachID); bytes.putLE(value.status); bytes.putLE(value.guestStatus)
            bytes.putLE(value.completed); bytes.putLE(value.total)
            bytes.putLE(UInt16(value.name.utf8.count)); bytes.putZeros(2); bytes += value.name.utf8
        case .installPhase(let value):
            bytes = value.encoded()
        case .error(let value):
            let detail = Array(value.detail.prefix(ControlV2.maxErrorDetailLength))
            bytes.putLE(value.code)
            bytes.putLE(value.failedKind)
            bytes.putLE(value.flags)
            bytes.putLE(value.state)
            bytes.putLE(UInt16(detail.count))
            bytes.putZeros(2)
            bytes.putLE(value.aux0)
            bytes.putLE(value.aux1)
            bytes.append(contentsOf: detail)
        }
        return bytes
    }

    /// Structure of a frame sent by the VMHost, as the controlling process reads it (reserved bytes, unknown flag bits, lengths).
    public static func parse(_ frame: ControlV2Frame) throws -> ControlV2Response {
        let payload = frame.payload
        guard frame.kind.acceptsPayloadLength(payload.count) else {
            throw ControlV2FatalError.badPayloadLength(kind: frame.kind.rawValue, length: UInt32(payload.count))
        }
        switch frame.kind {
        case .ready:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("READY") }
            let profile = payload.readLE(UInt32.self, at: 0)
            guard profile == ControlV2.readyProfile else { throw ControlV2FatalError.structure("READY profile \(profile)") }
            return .ready(profile: profile)
        case .ack:
            let flags = payload.readLE(UInt16.self, at: 6)
            guard flags & ~ControlV2Ack.flagReplayed == 0 else { throw ControlV2FatalError.structure("ACK flags") }
            let code = payload.readLE(UInt32.self, at: 0)
            guard code == ControlV2Ack.codeOK || code == ControlV2Ack.codeInProgress else {
                throw ControlV2FatalError.structure("ACK code \(code)")
            }
            return .ack(ControlV2Ack(code: code, ackedKind: payload.readLE(UInt16.self, at: 4),
                                     flags: flags, state: payload.readLE(UInt32.self, at: 8)))
        case .state:
            let flags = payload.readLE(UInt32.self, at: 4)
            guard flags & ~(ControlV2StateReport.flagConfigured | ControlV2StateReport.flagDisksNonEmpty) == 0 else {
                throw ControlV2FatalError.structure("STATE flags")
            }
            return .state(ControlV2StateReport(state: payload.readLE(UInt32.self, at: 0), flags: flags,
                                               lastReason: payload.readLE(UInt32.self, at: 8)))
        case .stateChanged:
            return .stateChanged(from: payload.readLE(UInt32.self, at: 0), to: payload.readLE(UInt32.self, at: 4),
                                 reason: payload.readLE(UInt32.self, at: 8))
        case .progress:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("PROGRESS") }
            return .progress(requestKind: payload.readLE(UInt32.self, at: 0), completed: payload.readLE(UInt64.self, at: 8),
                             total: payload.readLE(UInt64.self, at: 16))
        case .stats:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("STATS") }
            return .stats(ControlV2Stats(state: payload.readLE(UInt32.self, at: 0), pollCount: payload.readLE(UInt64.self, at: 8),
                                         framesPublished: payload.readLE(UInt64.self, at: 16),
                                         rssBytes: payload.readLE(UInt64.self, at: 24)))
        case .clipboardChanged:
            let clipboard = try ControlV2Clipboard.parse(payload)
            guard clipboard.validate() == nil else { throw ControlV2FatalError.structure("invalid CLIPBOARD_CHANGED value") }
            return .clipboardChanged(payload)
        case .agentCapabilities:
            guard payload.isZero(4..<8) else { throw ControlV2FatalError.nonZeroReserved("AGENT_CAPABILITIES") }
            return .agentCapabilities(payload.readLE(UInt32.self, at: 0))
        case .fileTransferStatus:
            guard frame.requestID == 0, payload.isZero(26..<28) else { throw ControlV2FatalError.structure("FILE_TRANSFER_STATUS header") }
            let length = Int(payload.readLE(UInt16.self, at: 24))
            guard payload.count == 28 + length, let name = String(bytes: payload[28...], encoding: .utf8) else {
                throw ControlV2FatalError.structure("FILE_TRANSFER_STATUS name")
            }
            let value = ControlV2FileTransferStatus(attachID: payload.readLE(UInt32.self, at: 0), status: payload.readLE(UInt16.self, at: 4), guestStatus: payload.readLE(UInt16.self, at: 6), completed: payload.readLE(UInt64.self, at: 8), total: payload.readLE(UInt64.self, at: 16), name: name)
            guard value.isValid else { throw ControlV2FatalError.structure("FILE_TRANSFER_STATUS value") }
            return .fileTransferStatus(value)
        case .installPhase:
            return .installPhase(try ControlV2InstallPhase.parse(payload))
        case .error:
            let flags = payload.readLE(UInt16.self, at: 6)
            guard flags & ~(ControlV2ErrorReport.flagReplayed | ControlV2ErrorReport.flagFatal) == 0 else {
                throw ControlV2FatalError.structure("ERROR flags")
            }
            let detailLength = Int(payload.readLE(UInt16.self, at: 12))
            guard detailLength <= ControlV2.maxErrorDetailLength, payload.count == 32 + detailLength else {
                throw ControlV2FatalError.badPayloadLength(kind: frame.kind.rawValue, length: UInt32(payload.count))
            }
            guard payload.isZero(14..<16) else { throw ControlV2FatalError.nonZeroReserved("ERROR") }
            return .error(ControlV2ErrorReport(
                code: payload.readLE(UInt32.self, at: 0), failedKind: payload.readLE(UInt16.self, at: 4), flags: flags,
                state: payload.readLE(UInt32.self, at: 8), aux0: payload.readLE(UInt64.self, at: 16),
                aux1: payload.readLE(UInt64.self, at: 24), detail: Array(payload[32...])))
        default:
            throw ControlV2FatalError.wrongDirection(frame.kind.rawValue)
        }
    }
}

// MARK: profile 128: installation messages (INSTALL_MESSAGES.md, ADR-0034)

/// The rules of the account that the installation creates (INSTALL_MESSAGES.md section 2). The wizard, `odctl` and the wire check use this one
/// code. A name is ASCII `A-Z a-z 0-9 _ -`, 1...20 characters, not one of the built-in names (compared without case). A password is 1...127
/// Unicode characters (508 bytes of UTF-8 at most), without control characters (`U+0000-U+001F`, `U+007F-U+009F`; so no NUL, CR or LF), and only
/// characters that XML 1.0 allows, because the answer file is XML.
public enum InstallCredentialRules {
    public static let maxUserLength = 20
    public static let maxPasswordCharacters = 127
    public static let maxPasswordBytes = 508
    public static let reservedUserNames = ["administrator", "guest", "defaultaccount", "wdagutilityaccount"]

    public enum UserProblem: Equatable { case empty, tooLong, badCharacter, reservedName }
    public enum PasswordProblem: Equatable { case empty, tooLong, controlCharacter, notXMLCharacter, notUTF8 }

    public static func userProblem(_ bytes: [UInt8]) -> UserProblem? {
        if bytes.isEmpty { return .empty }
        if bytes.count > maxUserLength { return .tooLong }
        for byte in bytes {
            let ok = (0x41...0x5A).contains(byte) || (0x61...0x7A).contains(byte) || (0x30...0x39).contains(byte) || byte == 0x5F || byte == 0x2D
            if !ok { return .badCharacter }
        }
        if reservedUserNames.contains(String(decoding: bytes, as: UTF8.self).lowercased()) { return .reservedName }
        return nil
    }

    public static func userProblem(_ text: String) -> UserProblem? { userProblem(Array(text.utf8)) }

    public static func passwordProblem(_ text: String) -> PasswordProblem? {
        if text.isEmpty { return .empty }
        var characters = 0
        for scalar in text.unicodeScalars {
            characters += 1
            let value = scalar.value
            if value < 0x20 || (0x7F...0x9F).contains(value) { return .controlCharacter }
            let xml = (0x20...0xD7FF).contains(value) || (0xE000...0xFFFD).contains(value) || (0x10000...0x10FFFF).contains(value)
            if !xml { return .notXMLCharacter }
        }
        if characters > maxPasswordCharacters || text.utf8.count > maxPasswordBytes { return .tooLong }
        return nil
    }

    public static func passwordProblem(bytes: [UInt8]) -> PasswordProblem? {
        bytes.withUnsafeBufferPointer { passwordProblem(buffer: $0) }
    }

    /// The same rules over bytes in place (no copy of the password). It decodes the scalars one by one, so no `String` of the password exists.
    public static func passwordProblem(buffer: UnsafeBufferPointer<UInt8>) -> PasswordProblem? {
        if buffer.isEmpty { return .empty }
        var decoder = UTF8()
        var iterator = buffer.makeIterator()
        var characters = 0
        var problem: PasswordProblem?
        loop: while true {
            switch decoder.decode(&iterator) {
            case .scalarValue(let scalar):
                characters += 1
                let value = scalar.value
                if problem == nil {
                    if value < 0x20 || (0x7F...0x9F).contains(value) { problem = .controlCharacter }
                    else if !((0x20...0xD7FF).contains(value) || (0xE000...0xFFFD).contains(value) || (0x10000...0x10FFFF).contains(value)) {
                        problem = .notXMLCharacter
                    }
                }
            case .emptyInput: break loop
            case .error: return .notUTF8
            }
        }
        if let problem { return problem }
        if characters > maxPasswordCharacters || buffer.count > maxPasswordBytes { return .tooLong }
        return nil
    }
}

/// Bytes of a secret (the installation password) in memory that is zeroed by `wipe()` and on release. It has no description and no `Codable`:
/// it cannot reach a log or a plist by accident. It is `Equatable` only through `ControlV2PrepareInstall`, which compares the bytes in place.
/// Swift strings the UI produced are outside this class's reach (a limit of `SecureField`, docs/testing/DESKTOP_APP.md section 9).
public final class ControlV2Secret {
    private var storage: UnsafeMutablePointer<UInt8>?
    public private(set) var count: Int

    public init(bytes: [UInt8]) {
        count = bytes.count
        if bytes.isEmpty {
            storage = nil
        } else {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: bytes.count)
            bytes.withUnsafeBufferPointer { pointer.initialize(from: $0.baseAddress!, count: $0.count) }
            storage = pointer
        }
    }

    /// Takes the bytes out of `bytes` and zeroes the source: no copy of the secret stays in the caller's array.
    public convenience init(consuming bytes: inout [UInt8]) {
        self.init(bytes: bytes)
        wipeControlBytes(&bytes)
    }

    /// Copies `count` bytes from `buffer`; the source stays the caller's to wipe.
    public init(copying buffer: UnsafeBufferPointer<UInt8>) {
        count = buffer.count
        if buffer.isEmpty {
            storage = nil
        } else {
            let pointer = UnsafeMutablePointer<UInt8>.allocate(capacity: buffer.count)
            pointer.initialize(from: buffer.baseAddress!, count: buffer.count)
            storage = pointer
        }
    }

    /// The UTF-8 of a string the UI holds, copied once into the secret without a second array (`withUTF8` makes the string contiguous
    /// in place). The string itself stays the caller's (a `SecureField` value; docs/testing/DESKTOP_APP.md section 9 names that limit).
    public static func utf8(of text: String) -> ControlV2Secret {
        var local = text
        return local.withUTF8 { ControlV2Secret(copying: $0) }
    }

    /// Byte equality without a copy of either secret.
    public func equals(_ other: ControlV2Secret) -> Bool {
        withBytes { a in other.withBytes { b in a.count == b.count && (a.count == 0 || memcmp(a.baseAddress!, b.baseAddress!, a.count) == 0) } }
    }

    public var isWiped: Bool { storage == nil }

    /// The bytes for the duration of `body`; empty after `wipe()`.
    public func withBytes<R>(_ body: (UnsafeBufferPointer<UInt8>) throws -> R) rethrows -> R {
        guard let storage else { return try body(UnsafeBufferPointer(start: nil, count: 0)) }
        return try body(UnsafeBufferPointer(start: storage, count: count))
    }

    public func wipe() {
        guard let pointer = storage else { return }
        memset_s(pointer, count, 0, count)
        pointer.deallocate()
        storage = nil
        count = 0
    }

    deinit { wipe() }
}

/// Zeroes the elements of an array in place (the array must be uniquely referenced, or a copy is zeroed instead).
public func wipeControlBytes(_ bytes: inout [UInt8]) {
    bytes.withUnsafeMutableBytes { buffer in
        if let base = buffer.baseAddress, buffer.count > 0 { memset_s(base, buffer.count, 0, buffer.count) }
    }
    bytes.removeAll(keepingCapacity: false)
}

/// How the installation of Windows is carried out. `manual` is the default: the user goes through Setup in the machine window (keyboard and
/// mouse by the input channel) and finishes the installation with `FINISH_INSTALL`; the medium stays attached until then. `unattended` is the
/// mode of ADR-0034 as first written: an account step, an answer file, the install runs by itself.
public enum InstallMode: String, CaseIterable, Equatable {
    case manual
    case unattended

    public static let `default`: InstallMode = .manual
}

/// The account of a MANUAL installation (PLAN-INPUT.md E, variants V0/V1 and V2; the variant is chosen by the probe X1 on a real Windows ISO).
/// `none`: `user_len = password_len = 0`, the user creates the account in OOBE. `local`: the name and the password of the wizard go in the
/// frame by the rules of `InstallCredentialRules`; only the account page of OOBE is skipped.
public enum ManualAccount: String, CaseIterable, Equatable {
    case none
    case local

    /// THE constant that switches the default after the probe X1: change it here and nowhere else (the wizard, `odctl` and the retry sheet read it).
    public static let `default`: ManualAccount = .local
}

/// `PREPARE_INSTALL` (kind 14). Holds the password only in a `ControlV2Secret`; the frame is built in one array that `wipeControlBytes` zeroes
/// after the write. `Equatable` compares the bytes in place; deliberately not `Codable` or `CustomStringConvertible`.
public struct ControlV2PrepareInstall {
    public static let headerLength = 16
    static let maxPayloadLength = headerLength + 255 + InstallCredentialRules.maxPasswordBytes

    /// `flags` bit 0: a manual installation (INSTALL_MESSAGES.md 2). `edition_index` is 0 then; `user_len = password_len = 0` is valid only
    /// with this bit. Bit 1 is `discard_target` (below). Every other bit MUST be 0 (`invalid_argument`, `aux0 = 0`). A VMHost that does not know the bit answers
    /// `invalid_argument` there: that is how a client learns that the manual mode is not supported.
    public static let flagManual: UInt16 = 1
    /// `flags` bit 1 `discard_target` (INSTALL_MESSAGES.md 2 and 5): the user confirmed that the target disk is erased. MUST be set for a new
    /// preparation from `installing` and from `failed`; without it the VMHost answers `install_exists` with `aux0` = the phase (3 or 5). The
    /// bit is set only after an explicit confirmation of the user (the sheet of the application, `--yes` of `odctl`), never by default.
    public static let flagDiscardTarget: UInt16 = 2

    public var flags: UInt16
    /// `0`: automatic edition (D5 of ADR-0034); in the manual mode the user chooses in Setup. Another value is `invalid_argument`, `aux0 = 2`.
    public var editionIndex: UInt16
    public var user: [UInt8]
    public var password: ControlV2Secret

    public init(flags: UInt16 = 0, editionIndex: UInt16 = 0, user: [UInt8], password: ControlV2Secret) {
        self.flags = flags
        self.editionIndex = editionIndex
        self.user = user
        self.password = password
    }

    /// A manual installation without an account: `user_len = password_len = 0` (the user creates the account in OOBE).
    public static func manualWithoutAccount() -> ControlV2PrepareInstall {
        ControlV2PrepareInstall(flags: flagManual, user: [], password: ControlV2Secret(bytes: []))
    }

    /// A manual installation with the local account of the wizard.
    public static func manual(user: [UInt8], password: ControlV2Secret) -> ControlV2PrepareInstall {
        ControlV2PrepareInstall(flags: flagManual, user: user, password: password)
    }

    public var mode: InstallMode { flags & Self.flagManual != 0 ? .manual : .unattended }
    public var discardTarget: Bool { flags & Self.flagDiscardTarget != 0 }

    /// The same request with `discard_target` set (after the confirmation of the user).
    public func confirmingDiscard() -> ControlV2PrepareInstall {
        ControlV2PrepareInstall(flags: flags | Self.flagDiscardTarget, editionIndex: editionIndex, user: user, password: password)
    }

    /// The whole frame (16 + payload bytes), in one array. The caller wipes it with `wipeControlBytes`.
    public func encodedFrame(requestID: UInt32) -> [UInt8] {
        let passwordCount = password.count
        let payloadLength = Self.headerLength + user.count + passwordCount
        var bytes: [UInt8] = []
        bytes.reserveCapacity(ControlV2.headerLength + payloadLength)
        bytes += ControlV2.magic
        bytes.putLE(ControlV2.version)
        bytes.putLE(ControlV2Kind.prepareInstall.rawValue)
        bytes.putLE(requestID)
        bytes.putLE(UInt32(payloadLength))
        bytes.putLE(flags)
        bytes.putLE(editionIndex)
        bytes.append(UInt8(truncatingIfNeeded: user.count))
        bytes.append(0)
        bytes.putLE(UInt16(truncatingIfNeeded: passwordCount))
        bytes.putZeros(8)
        bytes += user
        password.withBytes { bytes.append(contentsOf: $0) }
        return bytes
    }

    /// Structure (section 11 of v2): length, reserved bytes, counts. A frame that fails here is fatal.
    public static func parse(_ payload: [UInt8]) throws -> ControlV2PrepareInstall {
        guard payload.count >= headerLength, payload.count <= maxPayloadLength else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.prepareInstall.rawValue, length: UInt32(payload.count))
        }
        let userLength = Int(payload[4])
        let passwordLength = Int(payload.readLE(UInt16.self, at: 6))
        let manual = payload.readLE(UInt16.self, at: 0) & flagManual != 0
        // Without the manual bit both lengths are at least 1 (a zero is a protocol error). With it any pair is structure: `(0, 0)` is no
        // account, two non-zero values are the account, exactly one zero is a refusal of `validate` (`invalid_argument`, `aux0 = 4`), not a
        // fatal error (INSTALL_MESSAGES.md 2).
        guard passwordLength <= InstallCredentialRules.maxPasswordBytes,
              manual || (userLength >= 1 && passwordLength >= 1),
              payload.count == headerLength + userLength + passwordLength else {
            throw ControlV2FatalError.badPayloadLength(kind: ControlV2Kind.prepareInstall.rawValue, length: UInt32(payload.count))
        }
        guard payload[5] == 0, payload.isZero(8..<16) else { throw ControlV2FatalError.nonZeroReserved("PREPARE_INSTALL") }
        return ControlV2PrepareInstall(
            flags: payload.readLE(UInt16.self, at: 0), editionIndex: payload.readLE(UInt16.self, at: 2),
            user: Array(payload[headerLength..<(headerLength + userLength)]),
            password: payload.withUnsafeBufferPointer {
                ControlV2Secret(copying: UnsafeBufferPointer(rebasing: $0[(headerLength + userLength)...]))
            })
    }

    /// Values of section 2 in order: `invalid_argument` with `aux0` = the payload offset of the field (`0` flags, `2` edition, `4` a
    /// `user_len` above 20, `16` the name, `16 + user_len` the password). nil = valid.
    public func validate() -> ControlV2ValueError? {
        if flags & ~(Self.flagManual | Self.flagDiscardTarget) != 0 { return ControlV2ValueError(.invalidArgument, aux0: 0, detail: "flags") }
        if editionIndex != 0 { return ControlV2ValueError(.invalidArgument, aux0: 2, detail: "edition_index") }
        if mode == .manual, user.isEmpty, password.count == 0 { return nil }
        // Exactly one of the two lengths is zero (the manual pair `(0, 0)` returned above): not an account, not "no account".
        if mode == .manual, user.isEmpty != (password.count == 0) { return ControlV2ValueError(.invalidArgument, aux0: 4, detail: "user_len/password_len") }
        if user.count > InstallCredentialRules.maxUserLength { return ControlV2ValueError(.invalidArgument, aux0: 4, detail: "user_len") }
        if InstallCredentialRules.userProblem(user) != nil {
            return ControlV2ValueError(.invalidArgument, aux0: UInt64(Self.headerLength), detail: "user name")
        }
        let problem = password.withBytes { InstallCredentialRules.passwordProblem(buffer: $0) }
        if problem != nil {
            return ControlV2ValueError(.invalidArgument, aux0: UInt64(Self.headerLength + user.count), detail: "password")
        }
        return nil
    }
}

extension ControlV2PrepareInstall: Equatable {
    public static func == (lhs: ControlV2PrepareInstall, rhs: ControlV2PrepareInstall) -> Bool {
        lhs.flags == rhs.flags && lhs.editionIndex == rhs.editionIndex && lhs.user == rhs.user
            && lhs.password.equals(rhs.password)
    }
}

/// `FINISH_INSTALL` (kind 15): a bare header, no payload.
public enum ControlV2FinishInstall {
    public static func encodedFrame(requestID: UInt32) -> [UInt8] {
        var bytes: [UInt8] = []
        bytes += ControlV2.magic
        bytes.putLE(ControlV2.version)
        bytes.putLE(ControlV2Kind.finishInstall.rawValue)
        bytes.putLE(requestID)
        bytes.putLE(UInt32(0))
        return bytes
    }
}

/// `INSTALL_PHASE` (kind 72), the phase on the wire (INSTALL_MESSAGES.md section 3). `preparing` exists only here: the file has four phases.
public enum InstallPhase: UInt32, CaseIterable {
    /// No `install/state.json`.
    case absent = 0
    case preparing = 1
    case prepared = 2
    case installing = 3
    case completed = 4
    case failed = 5

    public var isTerminal: Bool { self == .completed || self == .failed }
}

/// The reasons of a failed installation: the values of `INSTALL_PHASE.reason`; the names are the `failure.code` of `install/state.json`.
public enum InstallFailureReason: UInt32, CaseIterable {
    case stopNotShutdown = 4
    case budgetExhausted = 5
    case resetLimitExhausted = 6
    case markerInvalid = 7
    case runnerExited = 8
    /// Reserved (REVIEW-contracts-3 A5): a start of the executor that fails is `io_error`, the phase stays `prepared`; VMHost sends no such phase.
    case runnerUnavailable = 9
    case hostStop = 10

    public var code: String {
        switch self {
        case .stopNotShutdown: return "stop_not_shutdown"
        case .budgetExhausted: return "budget_exhausted"
        case .resetLimitExhausted: return "reset_limit_exhausted"
        case .markerInvalid: return "marker_invalid"
        case .runnerExited: return "runner_exited"
        case .runnerUnavailable: return "runner_unavailable"
        case .hostStop: return "host_stop"
        }
    }

    public init?(code: String) {
        guard let found = Self.allCases.first(where: { $0.code == code }) else { return nil }
        self = found
    }
}

public struct ControlV2InstallPhase: Equatable {
    /// The event reflects the current state, not a transition (sent once after `CONFIGURE`, request ID 0).
    public static let flagSnapshot: UInt32 = 1
    /// `phase = completed` was accepted by the COM1 marker of a test medium, not by the marker on the payload disk.
    public static let flagTestSource: UInt32 = 2
    /// A manual installation: `installing` is valid in the state `stopped` (resumable), and `FINISH_INSTALL` ends it.
    public static let flagManual: UInt32 = 4

    public var phase: UInt32
    /// `preparing` only: 1 reading_iso, 2 converting_media, 3 verifying_media, 4 payload_disk, 5 nvram, 6 finalizing.
    public var step: UInt32
    public var attempt: UInt32
    public var restarts: UInt32
    public var reason: UInt32
    public var flags: UInt32

    public init(phase: UInt32, step: UInt32 = 0, attempt: UInt32 = 0, restarts: UInt32 = 0, reason: UInt32 = 0, flags: UInt32 = 0) {
        self.phase = phase
        self.step = step
        self.attempt = attempt
        self.restarts = restarts
        self.reason = reason
        self.flags = flags
    }

    public init(_ phase: InstallPhase, step: UInt32 = 0, attempt: UInt32 = 0, restarts: UInt32 = 0, reason: InstallFailureReason? = nil, flags: UInt32 = 0) {
        self.init(phase: phase.rawValue, step: step, attempt: attempt, restarts: restarts, reason: reason?.rawValue ?? 0, flags: flags)
    }

    public var installPhase: InstallPhase? { InstallPhase(rawValue: phase) }
    public var failureReason: InstallFailureReason? { InstallFailureReason(rawValue: reason) }
    public var isSnapshot: Bool { flags & Self.flagSnapshot != 0 }
    public var isTestSource: Bool { flags & Self.flagTestSource != 0 }
    public var isManual: Bool { flags & Self.flagManual != 0 }

    public func encoded() -> [UInt8] {
        var bytes: [UInt8] = []
        bytes.putLE(phase); bytes.putLE(step); bytes.putLE(attempt); bytes.putLE(restarts); bytes.putLE(reason); bytes.putLE(flags)
        return bytes
    }

    /// Structure and the rules of the sender (section 3): a frame that breaks them is a protocol violation of the VMHost.
    public static func parse(_ payload: [UInt8]) throws -> ControlV2InstallPhase {
        let value = ControlV2InstallPhase(
            phase: payload.readLE(UInt32.self, at: 0), step: payload.readLE(UInt32.self, at: 4), attempt: payload.readLE(UInt32.self, at: 8),
            restarts: payload.readLE(UInt32.self, at: 12), reason: payload.readLE(UInt32.self, at: 16), flags: payload.readLE(UInt32.self, at: 20))
        guard let phase = value.installPhase else { throw ControlV2FatalError.structure("INSTALL_PHASE phase \(value.phase)") }
        guard value.flags & ~(flagSnapshot | flagTestSource | flagManual) == 0 else { throw ControlV2FatalError.structure("INSTALL_PHASE flags") }
        if phase == .preparing {
            guard (1...6).contains(value.step) else { throw ControlV2FatalError.structure("INSTALL_PHASE step") }
        } else {
            guard value.step == 0 else { throw ControlV2FatalError.structure("INSTALL_PHASE step outside preparing") }
        }
        guard (phase == .absent) == (value.attempt == 0) else { throw ControlV2FatalError.structure("INSTALL_PHASE attempt") }
        if ![.installing, .completed, .failed].contains(phase) {
            guard value.restarts == 0 else { throw ControlV2FatalError.structure("INSTALL_PHASE restarts") }
        }
        if phase == .failed {
            guard value.failureReason != nil else { throw ControlV2FatalError.structure("INSTALL_PHASE reason") }
        } else {
            guard value.reason == 0 else { throw ControlV2FatalError.structure("INSTALL_PHASE reason outside failed") }
        }
        if value.isTestSource { guard phase == .completed else { throw ControlV2FatalError.structure("INSTALL_PHASE test_source") } }
        // Section 3, the `manual` bit: `failed` does not exist and `test_source` MUST be 0 (a manual `completed` comes from the user).
        if value.isManual {
            guard phase != .failed else { throw ControlV2FatalError.structure("INSTALL_PHASE failed with manual") }
            guard !value.isTestSource else { throw ControlV2FatalError.structure("INSTALL_PHASE test_source with manual") }
        }
        return value
    }
}
