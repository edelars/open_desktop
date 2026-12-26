import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODAtomics)
import ODAtomics
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// Writer side of frame transport v3/v4 (protocols/control/FRAME_TRANSPORT_V1.md; v4 enables ODMR only for interactive Windows runs;
// section 10 is the cursor, S10-14;
// section 11 is up to two screens, S10-15: one shared-memory object and one notification stream per screen).
//
// TEST-ONLY entry point: `--display-smoke pattern` runs a VMHost without a guest. `--display-smoke probe --display-screens 2`
// uses the S10-15 two-screen guest image through test-only profile 16.
// It creates a display session with OD_DISPLAY_PROFILE_TEST_PATTERN (one screen) or, with `--display-screens 2`,
// OD_DISPLAY_PROFILE_TWO_SCREENS_TEST (profile 4), publishes the frame of each screen into the shared-memory
// slot of its object and notifies the reader.
// S10-09: `--display-smoke probe` creates OD_DISPLAY_PROFILE_STAGE10_PROBE instead: the session holds the own guest code of
// S10-08 and has no mode and no frame until the guest runs. The publish loop advances the guest in quanta of
// `ProbeGuestRun.quantum` instructions through od_display_session_step until it executes HLT (the frame is published by the
// same loop as soon as the device reports it), or until the instruction budget is used up (a failure of this process).
// It is not part of the normal VMHost path and is never selected implicitly.
//
// Atomics go through the C shim FrameTransportAtomics.h (section 5.3). The frame
// is copied once: od_display_session_read_frame writes straight into the slot.
// S10-14: the same memory carries the cursor area (three 16 KiB image slots, own seqlock word `cursor_seq`)
// and the CURSOR notification (section 10). A cursor change never touches frame slots or sends FRAME.

enum FrameTransportError: Error, CustomStringConvertible {
    case usage
    case unsupportedHostPage
    case sharedMemory(String)
    case channel(String)
    case protocolViolation(String)
    case displayABI(String, UInt32)
    case hostRefusal(String)

    var description: String {
        switch self {
        case .usage:
            return "usage: od-vmhost-smoke --socket-fd FD --display-smoke pattern|probe [--display-probe-budget N (probe only)] [--display-poll-hz N] [--display-hold-until-claim 1] [--input-fd FD [--input-trace 1]]"
        case .unsupportedHostPage: return "host page size does not divide 16384"
        case .sharedMemory(let what): return "shared memory: \(what)"
        case .channel(let what): return "frame channel: \(what)"
        case .protocolViolation(let what): return "frame transport protocol: \(what)"
        case .displayABI(let call, let status): return "\(call) returned status \(status)"
        case .hostRefusal(let what): return "host refusal: \(what)"
        }
    }
}

/// Session profile of the test-only display smoke mode.
enum DisplaySmokeProfile {
    /// OD_DISPLAY_PROFILE_TEST_PATTERN (1) or, with two screens, OD_DISPLAY_PROFILE_TWO_SCREENS_TEST (4): no guest.
    case pattern
    /// OD_DISPLAY_PROFILE_STAGE10_PROBE (2): the guest probe of S10-08, advanced by `ProbeGuestRun`.
    case probe
#if OD_GRAPHICS_LAB
    case graphicsA
    case graphicsB
    case graphicsX86A
    case graphicsX86B
    case graphicsX86AAlt
    case graphicsX86BRed
    case graphicsX86BReversed
    case graphicsX86DDI
    case graphicsX86DDIRecovery

    var graphicsScene: UInt32? {
        switch self {
        case .graphicsA: 1
        case .graphicsB: 2
        case .graphicsX86A: 3
        case .graphicsX86B: 4
        case .graphicsX86AAlt: 5
        case .graphicsX86BRed: 6
        case .graphicsX86BReversed: 7
        case .graphicsX86DDI: 8
        case .graphicsX86DDIRecovery: 9
        default: nil
        }
    }
#endif
}

/// Command-line options of the test-only display smoke mode.
struct DisplaySmokeOptions {
    /// Default total instruction budget of the probe guest (it retires 25 983 instructions, tests/fixtures/guest/stage10/*.json).
    static let defaultProbeBudget: UInt64 = 1_000_000

    let socketFD: Int32
    let profile: DisplaySmokeProfile
#if OD_GRAPHICS_LAB
    var graphicsLabGateFD: Int32? = nil
#endif
    /// Instructions the probe guest may execute in total before the run fails; used only with the probe profile.
    let probeBudget: UInt64
    /// How often the publish loop checks the session; 60 Hz by default (S10-06).
    let pollHz: Int
    /// Test-only: hold publications back until the reader sets `reader_claim`, so a reader can
    /// observe generation 0 deterministically before the first frame.
    let holdUntilClaim: Bool
    /// S10-16: descriptor of the input channel (INPUT_TRANSPORT_V1.md 2.2); nil = no input channel.
    let inputFD: Int32?
    let inputVersion: UInt16
    /// S10-16, test-only: print the records that leave the VMHost input queue (section 10) instead of leaving them in the queue.
    let inputTrace: Bool
    /// S10-15, test-only: 1 (default) or 2 (profile 4 pattern / profile 16 guest probe).
    let screens: Int
    /// S10-24, test-only fault injection (DisplayFaultHook.swift); parsed in every build, acted on only in a debug build.
    let testFault: DisplayTestFault?
    /// S10-15, DEBUG-only event from the window harness; causes one post-close frame through the existing writer.
    let windowLifecycleTriggerFD: Int32?

    /// Returns nil when `--display-smoke` is absent (normal VMHost path).
    static func parse(_ args: [String]) throws -> DisplaySmokeOptions? {
        guard args.contains("--display-smoke") else { return nil }
        var socketFD: Int32 = -1
#if OD_GRAPHICS_LAB
        var graphicsLabGateFD: Int32?
#endif
        var pollHz = 60
        var hold = false
        var inputFD: Int32?
        var inputVersion: UInt16 = 1
        var inputTrace = false
        var screens = 1
        var testFault: DisplayTestFault?
        var windowLifecycleTriggerFD: Int32?
        var profile: DisplaySmokeProfile?
        var probeBudget: UInt64?
        var index = 0
        while index < args.count {
            let name = args[index]
            guard index + 1 < args.count else { throw FrameTransportError.usage }
            let value = args[index + 1]
            switch name {
            case "--socket-fd":
                guard let fd = Int32(value), fd >= 0 else { throw FrameTransportError.usage }
                socketFD = fd
            case "--display-smoke":
                switch value {
                case "pattern": profile = .pattern
                case "probe": profile = .probe
#if OD_GRAPHICS_LAB
                case "graphics-a": profile = .graphicsA
                case "graphics-b": profile = .graphicsB
                case "graphics-x86-a": profile = .graphicsX86A
                case "graphics-x86-b": profile = .graphicsX86B
                case "graphics-x86-a-alt": profile = .graphicsX86AAlt
                case "graphics-x86-b-red": profile = .graphicsX86BRed
                case "graphics-x86-b-reversed": profile = .graphicsX86BReversed
                case "graphics-x86-ddi": profile = .graphicsX86DDI
                case "graphics-x86-ddi-recovery": profile = .graphicsX86DDIRecovery
#endif
                default: throw FrameTransportError.usage
                }
#if OD_GRAPHICS_LAB
            case "--graphics-lab-gate-fd":
                guard graphicsLabGateFD == nil, let fd = Int32(value), fd >= 4 else {
                    throw FrameTransportError.usage
                }
                graphicsLabGateFD = fd
#endif
            case "--display-probe-budget":
                guard let budget = UInt64(value), budget > 0 else { throw FrameTransportError.usage }
                probeBudget = budget
            case "--display-poll-hz":
                guard let hz = Int(value), (1...1000).contains(hz) else { throw FrameTransportError.usage }
                pollHz = hz
            case "--display-hold-until-claim":
                guard value == "1" else { throw FrameTransportError.usage }
                hold = true
            case "--input-fd":
                guard let fd = Int32(value), fd >= 0 else { throw FrameTransportError.usage }
                inputFD = fd
            case "--input-version":
                guard let version = UInt16(value), version == 1 || version == 2 else { throw FrameTransportError.usage }
                inputVersion = version
            case "--input-trace":
                guard value == "1" else { throw FrameTransportError.usage }
                inputTrace = true
            case "--display-screens":
                guard value == "1" || value == "2", let count = Int(value) else { throw FrameTransportError.usage }
                screens = count
            case "--display-test-fault":
                // S10-24: the hook exists only in a debug build; a release build refuses the flag like any unknown one.
                guard DisplayTestFault.isCompiledIn, let fault = DisplayTestFault.parse(value) else { throw FrameTransportError.usage }
                testFault = fault
            case "--display-window-lifecycle-trigger-fd":
                guard let fd = Int32(value), fd >= 0 else { throw FrameTransportError.usage }
                windowLifecycleTriggerFD = fd
            default:
                throw FrameTransportError.usage
            }
            index += 2
        }
        guard socketFD >= 0, let profile else { throw FrameTransportError.usage }
#if OD_GRAPHICS_LAB
        if let scene = profile.graphicsScene {
            if let gateFD = graphicsLabGateFD {
                guard scene == 3 || scene == 4, args.count == 6,
                      args[0] == "--socket-fd", args[2] == "--display-smoke",
                      args[4] == "--graphics-lab-gate-fd", Int32(args[1]) == socketFD,
                      Int32(args[5]) == gateFD, gateFD != socketFD,
                      Darwin.fcntl(gateFD, F_GETFD) >= 0 else {
                    throw FrameTransportError.usage
                }
            } else {
                guard args.count == 4, args[0] == "--socket-fd", args[2] == "--display-smoke",
                      Int32(args[1]) == socketFD else {
                    throw FrameTransportError.usage
                }
            }
        } else {
            guard graphicsLabGateFD == nil else { throw FrameTransportError.usage }
        }
#endif
        // The probe is the only profile with a guest to run; its bounded budget has no meaning without it.
        guard profile == .probe || probeBudget == nil, screens == 1 || screens == 2 else {
            throw FrameTransportError.usage
        }
        // The input descriptor must be another one than the frame socket; the trace needs a channel.
        guard inputFD != socketFD, inputFD != nil || !inputTrace else { throw FrameTransportError.usage }
        guard inputFD != nil || inputVersion == 1 else { throw FrameTransportError.usage }
        guard windowLifecycleTriggerFD.map({ $0 != socketFD && $0 != inputFD }) ?? true,
              (testFault == .windowLifecycle) == (windowLifecycleTriggerFD != nil) else {
            throw FrameTransportError.usage
        }
        // S10-24 fault hooks drive screen 0 on one-screen profile 1. The S10-15 lifecycle hook is the only two-screen
        // exception: it publishes profile-4 screen frames first, then one bounded screen-0 follow-up generation.
        guard testFault == nil || (profile == .pattern && !hold
              && (screens == 1 || (screens == 2 && testFault == .windowLifecycle))) else {
            throw FrameTransportError.usage
        }
        var options = DisplaySmokeOptions(
            socketFD: socketFD, profile: profile, probeBudget: probeBudget ?? defaultProbeBudget, pollHz: pollHz, holdUntilClaim: hold, inputFD: inputFD, inputVersion: inputVersion, inputTrace: inputTrace,
            screens: screens, testFault: testFault, windowLifecycleTriggerFD: windowLifecycleTriggerFD)
#if OD_GRAPHICS_LAB
        options.graphicsLabGateFD = graphicsLabGateFD
#endif
        return options
    }
}

private extension Array where Element == UInt8 {
    mutating func appendLE<T: FixedWidthInteger>(_ value: T) {
        var le = value.littleEndian
        Swift.withUnsafeBytes(of: &le) { append(contentsOf: $0) }
    }
}

private func readLE<T: FixedWidthInteger>(_ bytes: [UInt8], _ offset: Int, as _: T.Type) -> T {
    var value: T = 0
    for i in 0..<MemoryLayout<T>.size { value |= T(truncatingIfNeeded: bytes[offset + i]) << T(8 * i) }
    return value
}

/// Shared memory layout constants (sections 3 and 10.3, version 2).
enum Layout {
    static let granule = 16_384
    static let headerSize = 64
    static let readerBlockOffset = 64
    /// `cursor_claim` in the reader block (10.3.3).
    static let cursorClaimOffset = 68
    static let descriptorsOffset = 128
    static let descriptorSize = 64
    /// Frame slots start after the cursor image slots (10.3.1).
    static let slotsOffset = 65_536
    static let cursorOffset = 384
    static let cursorDescriptorsOffset = 448
    static let cursorSlotsOffset = 16_384
    static let cursorSlotSize = 16_384
    static let cursorSlotCount = 3
    static let cursorMaxWidth: UInt32 = 64
    static let cursorMaxHeight: UInt32 = 64
    static let cursorFormatBGRA8888Premul: UInt32 = 2
    /// Device limits (DISPLAY_DEVICE.md 2: `MAX_WIDTH`, `MAX_HEIGHT`); the writer refuses a maximum outside them.
    static let deviceMaxWidth: UInt32 = 4096
    static let deviceMaxHeight: UInt32 = 2304
    static let magic: [UInt8] = Array("ODFS".utf8)
    static let pixelFormatBGRX8888: UInt32 = 1
}

/// Message constants (section 4).
private enum Message {
    static let magic: [UInt8] = Array("ODFT".utf8)
    static let version: UInt16 = 3
    static let headerLength = 16
    static let kindVersion: UInt16 = 0
    static let kindHello: UInt16 = 1
    static let kindAnnounce: UInt16 = 2
    static let kindMode: UInt16 = 3
    static let kindFrame: UInt16 = 4
    static let kindCursor: UInt16 = 5

    static func header(kind: UInt16, payloadLength: UInt32, version: UInt16 = Message.version) -> [UInt8] {
        var bytes = magic
        bytes.appendLE(version)
        bytes.appendLE(kind)
        bytes.appendLE(UInt32(0))
        bytes.appendLE(payloadLength)
        return bytes
    }

    /// Section 11.4: `flags` bit 0 ACTIVE, bit 1 DISABLED (screen 1 only); `screen` at offset 28.
    static func mode(count: UInt64, active: Bool, disabled: Bool = false, width: UInt32, height: UInt32, stride: UInt32,
                     format: UInt32, screen: UInt32, version: UInt16 = Message.version) -> [UInt8] {
        var bytes = header(kind: kindMode, payloadLength: 32, version: version)
        bytes.appendLE(count)
        bytes.appendLE(UInt32((active ? 1 : 0) | (disabled ? 2 : 0)))
        // ACTIVE = 0 means "no signal": the remaining fields are zero (section 4.2).
        bytes.appendLE(active ? width : 0)
        bytes.appendLE(active ? height : 0)
        bytes.appendLE(active ? stride : 0)
        bytes.appendLE(active ? format : 0)
        bytes.appendLE(screen)
        return bytes
    }

    /// Section 11.4: `screen` at offset 20.
    static func frame(generation: UInt64, modeChangeCount: UInt64, slot: UInt32, screen: UInt32,
                      version: UInt16 = Message.version) -> [UInt8] {
        var bytes = header(kind: kindFrame, payloadLength: 24, version: version)
        bytes.appendLE(generation)
        bytes.appendLE(modeChangeCount)
        bytes.appendLE(slot)
        bytes.appendLE(screen)
        return bytes
    }

    /// Section 11.4: `screen` at offset 12; CURSOR exists for screen 0 only.
    static func cursor(seq: UInt64, slot: UInt32, version: UInt16 = Message.version) -> [UInt8] {
        var bytes = header(kind: kindCursor, payloadLength: 16, version: version)
        bytes.appendLE(seq)
        bytes.appendLE(slot)
        bytes.appendLE(UInt32(0))
        return bytes
    }

    /// Section 11.4: ANNOUNCE of one screen object, 24 bytes of payload.
    static func announce(totalSize: UInt64, slotCount: UInt32, screen: UInt32, screenCount: UInt32,
                         version: UInt16 = Message.version) -> [UInt8] {
        var bytes = header(kind: kindAnnounce, payloadLength: 24, version: version)
        bytes.appendLE(totalSize)
        bytes.appendLE(slotCount)
        bytes.appendLE(screen)
        bytes.appendLE(screenCount)
        bytes.appendLE(UInt32(0))
        return bytes
    }
}

private func wait(fd: Int32, events: Int16, timeoutMs: Int32) throws -> Int16 {
    var p = pollfd(fd: fd, events: events, revents: 0)
    while true {
        let r = Darwin.poll(&p, 1, timeoutMs)
        if r >= 0 { return r == 0 ? 0 : p.revents }
        if errno == EINTR { continue }
        throw FrameTransportError.channel("poll failed errno \(errno)")
    }
}

/// Polls several descriptors (S10-16 adds the input channel to the frame socket); EINTR is retried.
private func pollAll(_ descriptors: inout [pollfd], timeoutMs: Int32) throws {
    while true {
        let r = Darwin.poll(&descriptors, nfds_t(descriptors.count), timeoutMs)
        if r >= 0 { return }
        if errno == EINTR { continue }
        throw FrameTransportError.channel("poll failed errno \(errno)")
    }
}

/// Sections 6.4, 10.5 and 11.5: at most one partial message, per screen one pending MODE and one pending FRAME, and one
/// pending CURSOR (screen 0). Order of sending: partial, MODE(0), FRAME(0), CURSOR, MODE(1), FRAME(1).
/// Bound: 48 + 2 * 48 + 2 * 40 + 32 = 256 bytes.
final class NotificationQueue {
    private var partial: [UInt8] = []
    private var pendingMode: [[UInt8]?] = [nil, nil]
    private var pendingFrame: [[UInt8]?] = [nil, nil]
    private var pendingCursor: [UInt8]?

    // S10-24: what the bound costs, observable instead of silent. A notification that is replaced or dropped before it
    // was sent is counted; the state it carried is not lost because the replacing message names a newer one (6.4, 11.5).
    private(set) var supersededFrames = 0
    private(set) var supersededModes = 0
    private(set) var supersededCursors = 0
    /// The largest `bufferedBytes` seen after a `queue*` call; never above 256 (11.5).
    private(set) var highWaterBytes = 0
    /// `send` answered EAGAIN: the socket buffer was full (the reader does not read). The proof that an overflow happened.
    private(set) var sendWouldBlock = 0
    /// `send` accepted only a part of a message: the rest stays in `partial` and goes first next time (6.4).
    private(set) var partialSends = 0

    var isEmpty: Bool {
        partial.isEmpty && pendingMode.allSatisfy { $0 == nil } && pendingFrame.allSatisfy { $0 == nil }
            && pendingCursor == nil
    }

    /// Bytes held by the queue; never above 256 (11.5).
    var bufferedBytes: Int {
        let partialBytes = partial.count
        let modeBytes: Int = pendingMode.reduce(0) { total, message in
            total + (message?.count ?? 0)
        }
        let frameBytes: Int = pendingFrame.reduce(0) { total, message in
            total + (message?.count ?? 0)
        }
        let cursorBytes = pendingCursor?.count ?? 0
        return partialBytes + modeBytes + frameBytes + cursorBytes
    }

    /// A new MODE of screen `screen` replaces its unsent MODE and drops its unsent FRAME (11.5).
    func queueMode(screen: Int, _ message: [UInt8]) {
        if pendingMode[screen] != nil { supersededModes += 1 }
        if pendingFrame[screen] != nil { supersededFrames += 1 }
        pendingMode[screen] = message
        pendingFrame[screen] = nil
        highWaterBytes = max(highWaterBytes, bufferedBytes)
    }

    /// A new FRAME of screen `screen` replaces its unsent FRAME.
    func queueFrame(screen: Int, _ message: [UInt8]) {
        if pendingFrame[screen] != nil { supersededFrames += 1 }
        pendingFrame[screen] = message
        highWaterBytes = max(highWaterBytes, bufferedBytes)
    }

    /// A new CURSOR replaces an unsent CURSOR; MODE and FRAME do not remove it and it does not remove them.
    func queueCursor(_ message: [UInt8]) {
        if pendingCursor != nil { supersededCursors += 1 }
        pendingCursor = message
        highWaterBytes = max(highWaterBytes, bufferedBytes)
    }

    /// One line for the log of the test-only display smoke (read by tests/system/display_failure_smoke.py).
    var statistics: String {
        "superseded_frames=\(supersededFrames) superseded_modes=\(supersededModes) superseded_cursors=\(supersededCursors) high_water_bytes=\(highWaterBytes) send_would_block=\(sendWouldBlock) partial_sends=\(partialSends)"
    }

    /// Sends as much as the non-blocking socket accepts, in the order of section 11.5.
    func flush(fd: Int32) throws {
        while true {
            if partial.isEmpty {
                if let mode = pendingMode[0] {
                    partial = mode
                    pendingMode[0] = nil
                } else if let frame = pendingFrame[0] {
                    partial = frame
                    pendingFrame[0] = nil
                } else if let cursor = pendingCursor {
                    partial = cursor
                    pendingCursor = nil
                } else if let mode = pendingMode[1] {
                    partial = mode
                    pendingMode[1] = nil
                } else if let frame = pendingFrame[1] {
                    partial = frame
                    pendingFrame[1] = nil
                } else {
                    return
                }
            }
            let n = partial.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            if n > 0 {
                if n < partial.count { partialSends += 1 }
                partial.removeFirst(n)
                continue
            }
            if n < 0 {
                if errno == EINTR { continue }
                if errno == EAGAIN || errno == EWOULDBLOCK {
                    sendWouldBlock += 1
                    return
                }
            }
            throw FrameTransportError.channel("send failed errno \(errno)")
        }
    }
}

/// One read of the device cursor (DISPLAY_DEVICE.md 15.10), as the writer needs it. `shapeSeq == 0` means no shape.
struct CursorSnapshot: Equatable {
    var cursorSeq: UInt64
    var enabled: Bool
    var shapeSeq: UInt64
    var width: UInt32
    var height: UInt32
    var format: UInt32
    var hotX: UInt32
    var hotY: UInt32
    var posX: UInt32
    var posY: UInt32
}

/// Writer: owns the shared memory object and the publication state (all private).
final class FrameTransportWriter {
    private let slotCount = 3
    /// Internal (not private) only so that apps/vmhost/Tests/CursorTransportTests.swift can play the reader and the attacker.
    let base: UnsafeMutableRawPointer
    private let totalSize: Int
    private let slotSize: Int
    private let maxWidth: UInt32
    private let maxHeight: UInt32
    private(set) var protocolVersion: UInt16
    private var shmFD: Int32
    // Private writer state; the writer never reads descriptors or the header back (section 5.1).
    private var slotGeneration: [UInt64]
    private var front: Int?
    private var lastPublished: UInt64 = 0
    private var queuedModeCount: UInt64 = 0
    /// `ACTIVE` of the last queued MODE of this screen (section 11.5: no frame is published while it is 0).
    private var queuedModeActive = false
    private let queue: NotificationQueue
    /// Screen of this object (section 11.3): 0 or 1.
    let screen: Int
    // Cursor publication state (section 10.5), private like the frame state.
    private var lastCursorSeq: UInt64 = 0
    private var cursorFront: Int?
    /// Published `cursor_seq` per cursor slot (0 = invalid); the oldest free slot is written next.
    private var cursorSlotSeq = [UInt64](repeating: 0, count: Layout.cursorSlotCount)
    /// `shape_seq` of the image bytes in each slot (0 = nothing valid), so an unchanged shape is not copied again.
    private var cursorSlotShape = [UInt64](repeating: 0, count: Layout.cursorSlotCount)

    /// Steps 1-7 of section 2.2 for a fixed maximum mode (test-only writer).
    init(maxWidth: UInt32, maxHeight: UInt32, screen: Int = 0, queue: NotificationQueue = NotificationQueue(),
         protocolVersion: UInt16 = Message.version) throws {
        self.screen = screen
        self.queue = queue
        guard protocolVersion == 3 || protocolVersion == 4 else {
            throw FrameTransportError.hostRefusal("unsupported ODFT version \(protocolVersion)")
        }
        self.protocolVersion = protocolVersion
        guard Self.pageSizeSupported() else { throw FrameTransportError.unsupportedHostPage }
        guard (1...Layout.deviceMaxWidth).contains(maxWidth), (1...Layout.deviceMaxHeight).contains(maxHeight) else {
            throw FrameTransportError.hostRefusal("mode \(maxWidth)x\(maxHeight) outside device limits")
        }
        let frameBytes = Int(maxWidth) * 4 * Int(maxHeight)
        let granule = Layout.granule
        let slotSize = (frameBytes + granule - 1) / granule * granule
        let total = Layout.slotsOffset + slotCount * slotSize
        self.slotSize = slotSize
        self.totalSize = total
        self.maxWidth = maxWidth
        self.maxHeight = maxHeight
        self.slotGeneration = Array(repeating: 0, count: slotCount)

        // 1-3: random name, O_EXCL create, immediate unlink; the name is never passed on.
        var fd: Int32 = -1
        for _ in 0..<8 {
            var random = [UInt8](repeating: 0, count: 8)
            arc4random_buf(&random, random.count)
            let name = "/odft." + random.map { String(format: "%02x", $0) }.joined()
            fd = vmhost_shm_create_excl(name)
            if fd >= 0 {
                if shm_unlink(name) != 0 {
                    let e = errno
                    Darwin.close(fd)
                    throw FrameTransportError.sharedMemory("shm_unlink errno \(e)")
                }
                break
            }
            if errno != EEXIST { throw FrameTransportError.sharedMemory("shm_open errno \(errno)") }
        }
        guard fd >= 0 else { throw FrameTransportError.sharedMemory("shm_open: name collisions") }
        self.shmFD = fd
        // 4: the single size change of the object.
        guard ftruncate(fd, off_t(total)) == 0 else {
            let e = errno
            Darwin.close(fd)
            throw FrameTransportError.sharedMemory("ftruncate errno \(e)")
        }
        // 5: other children of VMHost must not inherit the memory.
        guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else {
            let e = errno
            Darwin.close(fd)
            throw FrameTransportError.sharedMemory("fcntl FD_CLOEXEC errno \(e)")
        }
        // 6: map.
        guard let mapped = mmap(nil, total, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0),
              mapped != UnsafeMutableRawPointer(bitPattern: -1) else {
            let e = errno
            Darwin.close(fd)
            throw FrameTransportError.sharedMemory("mmap errno \(e)")
        }
        self.base = mapped
        // 7: header (plain stores, readable by the peer only after ANNOUNCE), then fence(release).
        base.storeBytes(of: Layout.magic[0], toByteOffset: 0, as: UInt8.self)
        base.storeBytes(of: Layout.magic[1], toByteOffset: 1, as: UInt8.self)
        base.storeBytes(of: Layout.magic[2], toByteOffset: 2, as: UInt8.self)
        base.storeBytes(of: Layout.magic[3], toByteOffset: 3, as: UInt8.self)
        base.storeBytes(of: protocolVersion.littleEndian, toByteOffset: 4, as: UInt16.self)
        base.storeBytes(of: UInt16(Layout.headerSize).littleEndian, toByteOffset: 6, as: UInt16.self)
        base.storeBytes(of: UInt32(screen).littleEndian, toByteOffset: 60, as: UInt32.self)
        base.storeBytes(of: UInt32(Layout.readerBlockOffset).littleEndian, toByteOffset: 8, as: UInt32.self)
        base.storeBytes(of: UInt32(Layout.descriptorsOffset).littleEndian, toByteOffset: 12, as: UInt32.self)
        base.storeBytes(of: UInt32(Layout.descriptorSize).littleEndian, toByteOffset: 16, as: UInt32.self)
        base.storeBytes(of: UInt32(slotCount).littleEndian, toByteOffset: 20, as: UInt32.self)
        base.storeBytes(of: UInt32(Layout.slotsOffset).littleEndian, toByteOffset: 24, as: UInt32.self)
        base.storeBytes(of: UInt32(slotSize).littleEndian, toByteOffset: 28, as: UInt32.self)
        base.storeBytes(of: Layout.pixelFormatBGRX8888.littleEndian, toByteOffset: 32, as: UInt32.self)
        base.storeBytes(of: maxWidth.littleEndian, toByteOffset: 36, as: UInt32.self)
        base.storeBytes(of: maxHeight.littleEndian, toByteOffset: 40, as: UInt32.self)
        base.storeBytes(of: UInt32(0), toByteOffset: 44, as: UInt32.self)
        base.storeBytes(of: UInt64(total).littleEndian, toByteOffset: 48, as: UInt64.self)
        base.storeBytes(of: UInt32(Layout.cursorOffset).littleEndian, toByteOffset: 56, as: UInt32.self)
        // Cursor area header (10.3.2): constants the reader checks.
        let cursorHeader: [UInt32] = [
            UInt32(Layout.cursorSlotCount), UInt32(Layout.descriptorSize), UInt32(Layout.cursorDescriptorsOffset),
            UInt32(Layout.cursorSlotsOffset), UInt32(Layout.cursorSlotSize), Layout.cursorMaxWidth,
            Layout.cursorMaxHeight, Layout.cursorFormatBGRA8888Premul,
        ]
        for (index, value) in cursorHeader.enumerated() {
            base.storeBytes(of: value.littleEndian, toByteOffset: Layout.cursorOffset + 4 * index, as: UInt32.self)
        }
        odft_fence_release()
    }

    deinit {
        munmap(base, totalSize)
        if shmFD >= 0 { Darwin.close(shmFD) }
    }

    /// The shared-memory object has not been announced yet, so a peer's v3/v4 HELLO may select its header version.
    func selectProtocolVersion(_ version: UInt16) throws {
        guard version == 3 || version == 4, shmFD >= 0 else {
            throw FrameTransportError.protocolViolation("cannot select ODFT version \(version) after ANNOUNCE")
        }
        protocolVersion = version
        base.storeBytes(of: version.littleEndian, toByteOffset: 4, as: UInt16.self)
        odft_fence_release()
    }

    private static func pageSizeSupported() -> Bool {
        let page = Int(getpagesize())
        return page > 0 && Layout.granule % page == 0
    }

    // MARK: pointers into the mapping

    private func word32(_ offset: Int) -> UnsafeMutablePointer<UInt32> {
        base.advanced(by: offset).assumingMemoryBound(to: UInt32.self)
    }

    private func word64(_ offset: Int) -> UnsafeMutablePointer<UInt64> {
        base.advanced(by: offset).assumingMemoryBound(to: UInt64.self)
    }

    private func descriptorOffset(_ slot: Int) -> Int { Layout.descriptorsOffset + Layout.descriptorSize * slot }

    private func slotPixels(_ slot: Int) -> UnsafeMutablePointer<UInt8> {
        base.advanced(by: Layout.slotsOffset + slot * slotSize).assumingMemoryBound(to: UInt8.self)
    }

    private func cursorDescriptorOffset(_ slot: Int) -> Int { Layout.cursorDescriptorsOffset + Layout.descriptorSize * slot }

    private func cursorImage(_ slot: Int) -> UnsafeMutablePointer<UInt8> {
        base.advanced(by: Layout.cursorSlotsOffset + slot * Layout.cursorSlotSize).assumingMemoryBound(to: UInt8.self)
    }

    // MARK: ANNOUNCE (section 4.3)

    /// One `sendmsg` with the descriptor. On EAGAIN/EINTR the same `sendmsg` is repeated.
    func sendAnnounce(on fd: Int32, screenCount: Int) throws {
        var message = Message.announce(totalSize: UInt64(totalSize), slotCount: UInt32(slotCount),
                                       screen: UInt32(screen), screenCount: UInt32(screenCount), version: protocolVersion)
        // cmsghdr on Darwin: len u32, level i32, type i32, data at offset 12; CMSG_LEN(4) = CMSG_SPACE(4) = 16.
        var control = [UInt8](repeating: 0, count: 16)
        control.withUnsafeMutableBytes { raw in
            raw.storeBytes(of: UInt32(16), toByteOffset: 0, as: UInt32.self)
            raw.storeBytes(of: Int32(SOL_SOCKET), toByteOffset: 4, as: Int32.self)
            raw.storeBytes(of: Int32(SCM_RIGHTS), toByteOffset: 8, as: Int32.self)
            raw.storeBytes(of: shmFD, toByteOffset: 12, as: Int32.self)
        }
        var sent = 0
        try message.withUnsafeMutableBytes { data in
            try control.withUnsafeMutableBytes { ctl in
                var iov = iovec(iov_base: data.baseAddress, iov_len: data.count)
                try withUnsafeMutablePointer(to: &iov) { iovPointer in
                    var header = msghdr()
                    header.msg_iov = iovPointer
                    header.msg_iovlen = 1
                    header.msg_control = ctl.baseAddress
                    header.msg_controllen = socklen_t(ctl.count)
                    while true {
                        let n = Darwin.sendmsg(fd, &header, 0)
                        if n > 0 {
                            sent = n
                            return
                        }
                        if n == 0 { throw FrameTransportError.channel("sendmsg(ANNOUNCE) sent 0 bytes") }
                        if errno == EINTR { continue }
                        if errno == EAGAIN || errno == EWOULDBLOCK {
                            _ = try wait(fd: fd, events: Int16(POLLOUT), timeoutMs: -1)
                            continue
                        }
                        throw FrameTransportError.channel("sendmsg(ANNOUNCE) errno \(errno)")
                    }
                }
            }
        }
        // The descriptor travels with the first byte; the rest goes without ancillary data.
        while sent < message.count {
            let n = message.withUnsafeBytes { Darwin.send(fd, $0.baseAddress! + sent, $0.count - sent, 0) }
            if n > 0 {
                sent += n
            } else if n < 0, errno == EINTR {
                continue
            } else if n < 0, errno == EAGAIN || errno == EWOULDBLOCK {
                _ = try wait(fd: fd, events: Int16(POLLOUT), timeoutMs: -1)
            } else {
                throw FrameTransportError.channel("send(ANNOUNCE tail) errno \(errno)")
            }
        }
        // The reader holds its own reference now; the mapping stays valid.
        Darwin.close(shmFD)
        shmFD = -1
    }

    // MARK: notifications (sections 6.3, 6.4)

    /// True once the reader has written a non-zero `reader_claim` (test-only publication gate).
    var readerHasClaimed: Bool { odft_load_relaxed_u32(word32(Layout.readerBlockOffset)) != 0 }

    /// Section 6.3: an active mode beyond the announced limits or with another format cannot be
    /// announced on this connection; that is a host refusal.
    func queueMode(count: UInt64, active: Bool, disabled: Bool = false, width: UInt32, height: UInt32, stride: UInt32,
                   format: UInt32) throws {
        if active {
            guard width >= 1, height >= 1, width <= maxWidth, height <= maxHeight,
                  format == Layout.pixelFormatBGRX8888, UInt64(stride) == UInt64(width) * 4 else {
                throw FrameTransportError.hostRefusal("mode \(width)x\(height) exceeds the announced layout")
            }
        }
        // DISABLED is only for screen 1 (section 11.4).
        if disabled && screen == 0 {
            throw FrameTransportError.hostRefusal("screen 0 cannot be disabled (section 11.4)")
        }
        queue.queueMode(screen: screen, Message.mode(count: count, active: active, disabled: disabled, width: width,
                                                     height: height, stride: stride, format: format,
                                                     screen: UInt32(screen), version: protocolVersion))
        queuedModeCount = count
        queuedModeActive = active
    }

    var hasPendingOutput: Bool { !queue.isEmpty }
    var statistics: String { queue.statistics }

    func flush(fd: Int32) throws { try queue.flush(fd: fd) }

    var queuedMode: UInt64 { queuedModeCount }
    var lastPublishedGeneration: UInt64 { lastPublished }

    // MARK: publication (sections 5.1, 6.2)

    /// Section 6.2: not `front`, not the slot the reader claims; the oldest of the rest.
    private func chooseSlot() -> Int? {
        let claim = Int(odft_load_relaxed_u32(word32(Layout.readerBlockOffset)))
        var best: Int?
        for s in 0..<slotCount {
            if s == front { continue }
            if claim >= 1, claim <= slotCount, s == claim - 1 { continue }
            if let b = best, slotGeneration[b] <= slotGeneration[s] { continue }
            best = s
        }
        return best
    }

    /// Reads the device frame straight into a free slot and publishes it.
    /// Returns true when a frame was published.
    func publishFrame(session: OpaquePointer, mode: od_display_mode) throws -> Bool {
        // Section 11.5: the frame of this writer's screen; screen 0 uses the same read as before.
        let index = UInt32(screen)
        return try publishFrame(mode: mode) { destination, length, info in
            od_display_session_read_screen_frame(session, index, destination, length, &info)
        }
    }

    /// The publication of `publishFrame(session:mode:)` over any frame source: `read` copies the frame into `destination`
    /// (`length` bytes), fills `info` and returns a display status. Internal only so that apps/vmhost/Tests can play a
    /// synthetic writer without a device (FRAME_TRANSPORT_V1.md 11.10, item 5).
    func publishFrame(
        mode: od_display_mode,
        read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32,
        benchmarkSample: ((UInt64, UInt64, UInt64, UInt64) -> Void)? = nil
    ) throws -> Bool {
        // 11.5: a screen whose last MODE is inactive (no signal, disabled) has no frame to publish; nothing is chosen,
        // invalidated or read for it. A frame of a newer mode queues its MODE first, below.
        if !queuedModeActive && mode.mode_change_count == queuedModeCount { return false }
        guard let slot = chooseSlot() else { return false }
        let descriptor = descriptorOffset(slot)
        // 5.1 steps 2-3: invalidate, make the mark visible before any pixel write.
        odft_store_relaxed_u64(word64(descriptor), 0)
        odft_fence_release()
        slotGeneration[slot] = 0
        // Section 3.5 order: width/height limits first, then stride, then the product (in UInt64).
        guard mode.width >= 1, mode.height >= 1, mode.width <= maxWidth, mode.height <= maxHeight,
              mode.format == Layout.pixelFormatBGRX8888, UInt64(mode.stride) == UInt64(mode.width) * 4,
              UInt64(mode.stride) * UInt64(mode.height) <= UInt64(slotSize) else {
            throw FrameTransportError.hostRefusal("mode \(mode.width)x\(mode.height) exceeds the announced layout")
        }
        let length = Int(mode.stride) * Int(mode.height)
        // 5.1 step 4: the single copy, device memory -> slot.
        var info = od_display_frame_info()
        info.abi_version = vmhost_display_abi_version_v1()
        info.struct_size = UInt32(OD_DISPLAY_FRAME_INFO_SIZE_V1)
        let copyWallStart = benchmarkSample == nil ? 0 : DispatchTime.now().uptimeNanoseconds
        let copyCPUStart = benchmarkSample == nil ? 0 : s10BenchmarkThreadCPUTimeNs()
        let status = read(slotPixels(slot), length, &info)
        let copyCPUTime = benchmarkSample == nil ? 0 : s10BenchmarkThreadCPUTimeNs() &- copyCPUStart
        let copyWallTime = benchmarkSample == nil ? 0 : DispatchTime.now().uptimeNanoseconds &- copyWallStart
        if status != OD_DISPLAY_STATUS_OK.rawValue {
            switch status {
            case OD_DISPLAY_STATUS_NO_FRAME.rawValue, OD_DISPLAY_STATUS_NO_ACTIVE_MODE.rawValue,
                 OD_DISPLAY_STATUS_MODE_CHANGED.rawValue, OD_DISPLAY_STATUS_BUFFER_LENGTH.rawValue:
                return false // slot stays invalid; retry on the next check
            default:
                throw FrameTransportError.displayABI("od_display_session_read_screen_frame", status)
            }
        }
        // 6.3: a mode beyond the announced limits cannot be published on this connection.
        guard info.width >= 1, info.height >= 1, info.width <= maxWidth, info.height <= maxHeight,
              info.format == Layout.pixelFormatBGRX8888, UInt64(info.stride) == UInt64(info.width) * 4,
              UInt64(info.stride) * UInt64(info.height) <= UInt64(slotSize) else {
            throw FrameTransportError.hostRefusal("frame \(info.width)x\(info.height) exceeds the announced layout")
        }
        // 5.1 step 5.
        let generation = info.generation
        let modeCount = info.mode_change_count
        if generation <= lastPublished || modeCount < queuedModeCount { return false }
        if modeCount > queuedModeCount {
            try queueMode(count: modeCount, active: true, width: info.width, height: info.height,
                          stride: info.stride, format: info.format)
        }
        // Steps 6-7: relaxed field stores, then the release store of generation.
        odft_store_relaxed_u64(word64(descriptor + 8), modeCount)
        odft_store_relaxed_u32(word32(descriptor + 16), info.width)
        odft_store_relaxed_u32(word32(descriptor + 20), info.height)
        odft_store_relaxed_u32(word32(descriptor + 24), info.stride)
        odft_store_relaxed_u32(word32(descriptor + 28), info.format)
        odft_store_relaxed_u32(word32(descriptor + 32), 1) // READY
        odft_store_relaxed_u32(word32(descriptor + 36), 0)
        odft_store_relaxed_u64(word64(descriptor + 40), 0)
        odft_store_relaxed_u64(word64(descriptor + 48), 0)
        odft_store_relaxed_u64(word64(descriptor + 56), 0)
        odft_store_release_u64(word64(descriptor), generation)
        let publishMachTime = benchmarkSample == nil ? 0 : s10BenchmarkMachTimeNs()
        slotGeneration[slot] = generation
        front = slot
        lastPublished = generation
        benchmarkSample?(generation, copyWallTime, copyCPUTime, publishMachTime)
        // Step 8: the socket write happens after the publication.
        queue.queueFrame(screen: screen, Message.frame(generation: generation, modeChangeCount: modeCount,
                                                       slot: UInt32(slot), screen: UInt32(screen), version: protocolVersion))
        return true
    }

    // MARK: cursor publication (section 10.5)

    /// Section 10.5 slot choice: not `cursor_front`, not the slot the reader claims (`cursor_claim`, untrusted:
    /// 0 or above 3 means nothing is held); the oldest of the rest. At most two slots are excluded, so one remains.
    private func chooseCursorSlot() -> Int {
        let claim = Int(odft_load_relaxed_u32(word32(Layout.cursorClaimOffset)))
        var best: Int?
        for j in 0..<Layout.cursorSlotCount {
            if j == cursorFront { continue }
            if claim >= 1, claim <= Layout.cursorSlotCount, j == claim - 1 { continue }
            if let b = best, cursorSlotSeq[b] <= cursorSlotSeq[j] { continue }
            best = j
        }
        return best! // three slots, at most two excluded
    }

    /// Publishes `state` when its `cursorSeq` is newer than the last published one. `readImage` copies the published
    /// image of the device straight into `destination` (`length` bytes) and returns the snapshot it copied, or nil
    /// if the copy was refused; it is called only when the slot does not already hold this shape.
    /// Never touches frame slots, frame descriptors, FRAME or MODE. Returns true when a CURSOR was queued.
    func publishCursor(
        _ state: CursorSnapshot,
        readImage: (_ destination: UnsafeMutablePointer<UInt8>, _ length: Int) throws -> CursorSnapshot?
    ) throws -> Bool {
        guard state.cursorSeq > lastCursorSeq else { return false }
        // The device never reports an invalid state; a violation is a host refusal, not something to publish.
        let hasShape = state.shapeSeq != 0
        if hasShape {
            guard (1...Layout.cursorMaxWidth).contains(state.width), (1...Layout.cursorMaxHeight).contains(state.height),
                  state.format == Layout.cursorFormatBGRA8888Premul, state.hotX < state.width, state.hotY < state.height else {
                throw FrameTransportError.hostRefusal("cursor shape \(state.width)x\(state.height) is outside the announced layout")
            }
        } else {
            guard !state.enabled, state.width == 0, state.height == 0, state.format == 0, state.hotX == 0, state.hotY == 0 else {
                throw FrameTransportError.hostRefusal("cursor without a shape reports shape fields")
            }
        }
        guard state.posX < maxWidth, state.posY < maxHeight else {
            throw FrameTransportError.hostRefusal("cursor position \(state.posX),\(state.posY) is outside the announced frame limits")
        }
        let slot = chooseCursorSlot()
        let descriptor = cursorDescriptorOffset(slot)
        // 10.5 steps 2-3: invalidate, make the mark visible before any write into the slot.
        odft_store_relaxed_u64(word64(descriptor), 0)
        odft_fence_release()
        cursorSlotSeq[slot] = 0
        // Step 4: the image is copied only when the slot holds other bytes (the shape did not change otherwise).
        if hasShape, cursorSlotShape[slot] != state.shapeSeq {
            cursorSlotShape[slot] = 0
            let length = Int(state.width) * Int(state.height) * 4
            guard let copied = try readImage(cursorImage(slot), length), copied.shapeSeq == state.shapeSeq,
                  copied.width == state.width, copied.height == state.height else {
                return false // slot stays invalid; retried on the next check
            }
            cursorSlotShape[slot] = state.shapeSeq
        }
        // Step 5: relaxed field stores, one per field.
        odft_store_relaxed_u64(word64(descriptor + 8), state.shapeSeq)
        odft_store_relaxed_u32(word32(descriptor + 16), state.enabled ? 1 : 0)
        odft_store_relaxed_u32(word32(descriptor + 20), state.width)
        odft_store_relaxed_u32(word32(descriptor + 24), state.height)
        odft_store_relaxed_u32(word32(descriptor + 28), state.format)
        odft_store_relaxed_u32(word32(descriptor + 32), state.hotX)
        odft_store_relaxed_u32(word32(descriptor + 36), state.hotY)
        odft_store_relaxed_u32(word32(descriptor + 40), state.posX)
        odft_store_relaxed_u32(word32(descriptor + 44), state.posY)
        odft_store_relaxed_u64(word64(descriptor + 48), 0)
        odft_store_relaxed_u64(word64(descriptor + 56), 0)
        // Step 6: the release store of cursor_seq publishes the slot.
        odft_store_release_u64(word64(descriptor), state.cursorSeq)
        // Step 7.
        cursorSlotSeq[slot] = state.cursorSeq
        queue.queueCursor(Message.cursor(seq: state.cursorSeq, slot: UInt32(slot), version: protocolVersion))
        cursorFront = slot
        lastCursorSeq = state.cursorSeq
        return true
    }

    var lastPublishedCursorSeq: UInt64 { lastCursorSeq }
    /// Bytes waiting in the notification queue (never above 256).
    var queuedBytes: Int { queue.bufferedBytes }
}

// MARK: test-only display smoke (VMHost without a guest)

/// S10-09: the probe guest of OD_DISPLAY_PROFILE_STAGE10_PROBE advanced in quanta through od_display_session_step.
/// The frame loop checks the device between two quanta. HLT ends the run of the guest (final, later quanta are not issued);
/// a guest failure or a spent budget without HLT is a failure of VMHost (exit status 1; the viewer reports a non-zero status).
final class ProbeGuestRun {
    /// Instructions per quantum. The probe retires 25 983 instructions, so it takes four quanta.
    static let quantum: UInt64 = 8_192

    private var remaining: UInt64
    private var executedCount: UInt64 = 0
    private var quanta = 0
    private(set) var halted = false

    init(budget: UInt64) { remaining = budget }

    var isRunning: Bool { !halted }

    /// Runs one quantum; does nothing after HLT.
    func advance(session: OpaquePointer) throws {
        guard !halted else { return }
        let budget = min(Self.quantum, remaining)
        var report = od_display_step_report()
        report.abi_version = vmhost_display_abi_version_v1()
        report.struct_size = UInt32(OD_DISPLAY_STEP_REPORT_SIZE_V1)
        let status = od_display_session_step(session, budget, &report)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_step", status)
        }
        guard report.instructions_executed <= budget else {
            throw FrameTransportError.hostRefusal("probe step executed \(report.instructions_executed) of \(budget) instructions")
        }
        quanta += 1
        executedCount += report.instructions_executed
        remaining -= report.instructions_executed
        switch report.outcome {
        case OD_DISPLAY_STEP_HALTED.rawValue:
            halted = true
            fputs("od-vmhost-smoke: display-smoke probe halted after \(executedCount) instructions in \(quanta) quanta\n", stderr)
        case OD_DISPLAY_STEP_BUDGET_EXHAUSTED.rawValue:
            guard remaining > 0 else {
                throw FrameTransportError.hostRefusal("probe guest did not reach HLT within \(executedCount) instructions")
            }
            // A quantum that executes nothing while budget remains would spin forever: no progress is a failure.
            guard report.instructions_executed > 0 else {
                throw FrameTransportError.hostRefusal("probe guest made no progress after \(executedCount) instructions")
            }
        case OD_DISPLAY_STEP_FAILED.rawValue:
            throw FrameTransportError.hostRefusal("probe guest ended abnormally after \(executedCount) instructions")
        default:
            throw FrameTransportError.hostRefusal("unexpected probe step outcome \(report.outcome)")
        }
    }
}

enum DisplaySmoke {
    private static func currentMode(_ session: OpaquePointer) throws -> od_display_mode {
        var mode = od_display_mode()
        mode.abi_version = vmhost_display_abi_version_v1()
        mode.struct_size = UInt32(OD_DISPLAY_MODE_SIZE_V1)
        let status = od_display_session_mode(session, &mode)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_mode", status)
        }
        return mode
    }

    /// Maximum of one screen's shared-memory object (FRAME_TRANSPORT_V1.md 11.3, test-only writer with a fixed mode): the
    /// initial mode of a screen that has one. A screen without a mode (NO_MODE or DISABLED, for example screen 1 of a guest
    /// that does not know it, DISPLAY_DEVICE.md 16.2) announces the device limits so that any mode set later fits. This is
    /// not a refusal: the connection stays and the window of that screen shows "no signal" (11.7).
    static func writerLimits(of mode: od_display_screen_mode) -> (width: UInt32, height: UInt32) {
        let active = mode.flags & vmhost_display_mode_flag_active() != 0
        return active ? (mode.width, mode.height) : (Layout.deviceMaxWidth, Layout.deviceMaxHeight)
    }

    /// Section 11.3: every object of the connection, created before the first ANNOUNCE, sharing one notification queue.
    static func makeWriters(session: OpaquePointer, screens: Int, queue: NotificationQueue) throws -> [FrameTransportWriter] {
        var writers: [FrameTransportWriter] = []
        for screen in 0..<screens {
            let limits = writerLimits(of: try screenMode(session, screen: screen))
            writers.append(try FrameTransportWriter(maxWidth: limits.width, maxHeight: limits.height, screen: screen, queue: queue))
        }
        return writers
    }

    /// Test-only same-owner producer for S10-16: publish one firmware-owner frame over the existing frame transport.
    /// The `read` closure supplies bytes and metadata from the same C owner token; no display session is created here.
    static func publishOwnerFrame(
        on fd: Int32,
        mode: od_display_mode,
        read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32
    ) throws -> UInt64? {
        guard mode.flags & vmhost_display_mode_flag_active() != 0,
              mode.width > 0, mode.height > 0, mode.mode_change_count > 0 else {
            throw FrameTransportError.hostRefusal("owner frame publication requires an active mode")
        }
        // Protect every protocol write, including VERSION on a foreign HELLO, from SIGPIPE.
        var noSignal: Int32 = 1
        guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSignal, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
            throw FrameTransportError.channel("owner frame SO_NOSIGPIPE errno \(errno)")
        }
        guard let hello = try readHello(from: fd) else {
            throw FrameTransportError.channel("EOF before owner frame HELLO")
        }
        guard Array(hello[0..<4]) == Message.magic else {
            throw FrameTransportError.protocolViolation("owner frame HELLO has foreign magic")
        }
        let peerVersion: UInt16 = readLE(hello, 4, as: UInt16.self)
        guard peerVersion == Message.version else {
            let reply = Message.header(kind: Message.kindVersion, payloadLength: 0)
            _ = reply.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            throw FrameTransportError.hostRefusal("owner frame peer version \(peerVersion) is not \(Message.version)")
        }
        let kind: UInt16 = readLE(hello, 6, as: UInt16.self)
        let reserved: UInt32 = readLE(hello, 8, as: UInt32.self)
        let length: UInt32 = readLE(hello, 12, as: UInt32.self)
        guard kind == Message.kindHello, reserved == 0, length == 0 else {
            throw FrameTransportError.protocolViolation("malformed owner frame HELLO")
        }

        let flags = fcntl(fd, F_GETFL)
        guard flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else {
            throw FrameTransportError.channel("owner frame O_NONBLOCK errno \(errno)")
        }
        let queue = NotificationQueue()
        let writer = try FrameTransportWriter(maxWidth: mode.width, maxHeight: mode.height,
                                              screen: 0, queue: queue)
        try writer.sendAnnounce(on: fd, screenCount: 1)
        try writer.queueMode(count: mode.mode_change_count, active: true, width: mode.width,
                             height: mode.height, stride: mode.stride, format: mode.format)
        try flushOwnerFrameOutput(writer, fd: fd)
        let published = try writer.publishFrame(mode: mode, read: read)
        try flushOwnerFrameOutput(writer, fd: fd)
        fputs("od-vmhost-smoke: owner frame notification queue \(queue.statistics)\n", stderr)
        return published ? writer.lastPublishedGeneration : nil
    }

    /// Persistent same-owner publication used only by the combined input/ConIn smoke. The writer and shared-memory
    /// mapping remain alive across READY, DOWN, and UP so an independent reader observes one ODFT connection.
    static func openOwnerFrameStream(
        on fd: Int32,
        mode: od_display_mode,
        helloTimeoutMs: Int32? = nil,
        read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32,
        benchmarkSample: ((UInt64, UInt64, UInt64, UInt64) -> Void)? = nil
    ) throws -> OwnerFrameStream {
        guard mode.flags & vmhost_display_mode_flag_active() != 0,
              mode.width > 0, mode.height > 0, mode.mode_change_count > 0 else {
            throw FrameTransportError.hostRefusal("owner frame stream requires an active mode")
        }
        var noSignal: Int32 = 1
        guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSignal, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
            throw FrameTransportError.channel("owner frame SO_NOSIGPIPE errno \(errno)")
        }
        let hello: [UInt8]?
        if let helloTimeoutMs {
            hello = try readHello(from: fd, timeoutMs: helloTimeoutMs)
        } else {
            hello = try readHello(from: fd)
        }
        guard let hello else { throw FrameTransportError.channel("EOF before owner frame HELLO") }
        guard Array(hello[0..<4]) == Message.magic else { throw FrameTransportError.protocolViolation("owner frame HELLO has foreign magic") }
        let peerVersion: UInt16 = readLE(hello, 4, as: UInt16.self)
        guard peerVersion == Message.version else {
            let reply = Message.header(kind: Message.kindVersion, payloadLength: 0)
            _ = reply.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            throw FrameTransportError.hostRefusal("owner frame peer version \(peerVersion) is not \(Message.version)")
        }
        let kind: UInt16 = readLE(hello, 6, as: UInt16.self)
        let reserved: UInt32 = readLE(hello, 8, as: UInt32.self)
        let length: UInt32 = readLE(hello, 12, as: UInt32.self)
        guard kind == Message.kindHello, reserved == 0, length == 0 else {
            throw FrameTransportError.protocolViolation("malformed owner frame HELLO")
        }
        let flags = fcntl(fd, F_GETFL)
        guard flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else {
            throw FrameTransportError.channel("owner frame O_NONBLOCK errno \(errno)")
        }
        let writer = try FrameTransportWriter(maxWidth: mode.width, maxHeight: mode.height, screen: 0)
        try writer.sendAnnounce(on: fd, screenCount: 1)
        try writer.queueMode(count: mode.mode_change_count, active: true, width: mode.width, height: mode.height,
                             stride: mode.stride, format: mode.format)
        try flushOwnerFrameOutput(writer, fd: fd)
        guard try writer.publishFrame(mode: mode, read: read, benchmarkSample: benchmarkSample) else {
            throw FrameTransportError.hostRefusal("owner READY frame was not published")
        }
        try flushOwnerFrameOutput(writer, fd: fd)
        return OwnerFrameStream(fd: fd, writer: writer)
    }

    /// Queues and fully drains one newer frame on the persistent owner stream.
    static func publishOwnerFrame(
        stream: OwnerFrameStream,
        mode: od_display_mode,
        read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32,
        benchmarkSample: ((UInt64, UInt64, UInt64, UInt64) -> Void)? = nil
    ) throws -> UInt64? {
        guard mode.flags & vmhost_display_mode_flag_active() != 0,
              mode.width > 0, mode.height > 0, mode.mode_change_count > 0 else {
            throw FrameTransportError.hostRefusal("owner frame publication requires an active mode")
        }
        if mode.mode_change_count != stream.writer.queuedMode {
            try stream.writer.queueMode(count: mode.mode_change_count, active: true, width: mode.width,
                                        height: mode.height, stride: mode.stride, format: mode.format)
        }
        let published = try stream.writer.publishFrame(mode: mode, read: read, benchmarkSample: benchmarkSample)
        try flushOwnerFrameOutput(stream.writer, fd: stream.fd)
        return published ? stream.writer.lastPublishedGeneration : nil
    }

    /// The one-frame smoke has no event loop after this helper returns, so it must drain the existing writer queue before
    /// releasing its shared-memory mapping. Partial sends/EAGAIN retain FRAME_TRANSPORT's normal queue state.
    private static func flushOwnerFrameOutput(_ writer: FrameTransportWriter, fd: Int32) throws {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        while writer.hasPendingOutput {
            try writer.flush(fd: fd)
            if !writer.hasPendingOutput { return }
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw FrameTransportError.channel("owner frame output timed out before FRAME drained") }
            let remainingMs = Int32(min(100, max(1, (deadline - now + 999_999) / 1_000_000)))
            let events = try wait(fd: fd, events: Int16(POLLOUT), timeoutMs: remainingMs)
            if events & Int16(POLLERR | POLLHUP | POLLNVAL) != 0 {
                throw FrameTransportError.channel("owner frame peer closed before queued output drained")
            }
        }
    }

    /// Mode, flags and counters of one screen (DISPLAY_DEVICE.md 16.10). Flags: 1 ACTIVE, 2 HAS_FRAME, 4 DISABLED.
    static func screenMode(_ session: OpaquePointer, screen: Int) throws -> od_display_screen_mode {
        var mode = od_display_screen_mode()
        mode.abi_version = vmhost_display_abi_version_v1()
        mode.struct_size = UInt32(MemoryLayout<od_display_screen_mode>.size)
        let status = od_display_session_screen_mode(session, UInt32(screen), &mode)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_screen_mode", status)
        }
        return mode
    }

    /// One read of the device cursor through the display ABI (S10-14, DISPLAY_DEVICE.md 15.10, 15.11).
    /// nil on `BUSY`: the check is skipped and repeated at the next one.
    static func cursorSnapshot(_ session: OpaquePointer) throws -> CursorSnapshot? {
        var state = od_display_cursor_state()
        state.abi_version = vmhost_display_abi_version_v2()
        state.struct_size = UInt32(OD_DISPLAY_CURSOR_STATE_SIZE_V2)
        let status = od_display_session_cursor_state(session, &state)
        if status == OD_DISPLAY_STATUS_BUSY.rawValue { return nil }
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_cursor_state", status)
        }
        return snapshot(of: state)
    }

    static func snapshot(of state: od_display_cursor_state) -> CursorSnapshot {
        CursorSnapshot(
            cursorSeq: state.cursor_seq, enabled: state.flags & vmhost_display_cursor_flag_enabled() != 0,
            shapeSeq: state.shape_seq, width: state.width, height: state.height, format: state.format,
            hotX: state.hot_x, hotY: state.hot_y, posX: state.pos_x, posY: state.pos_y)
    }

    /// Copies the published cursor image straight into the transport slot; nil when the device refuses (no shape, length).
    static func readCursorImage(
        _ session: OpaquePointer, into destination: UnsafeMutablePointer<UInt8>, length: Int
    ) throws -> CursorSnapshot? {
        var state = od_display_cursor_state()
        state.abi_version = vmhost_display_abi_version_v2()
        state.struct_size = UInt32(OD_DISPLAY_CURSOR_STATE_SIZE_V2)
        let status = od_display_session_read_cursor_image(session, destination, length, &state)
        switch status {
        case OD_DISPLAY_STATUS_OK.rawValue:
            return snapshot(of: state)
        case OD_DISPLAY_STATUS_NO_CURSOR_SHAPE.rawValue, OD_DISPLAY_STATUS_CURSOR_BUFFER_LENGTH.rawValue,
             OD_DISPLAY_STATUS_BUSY.rawValue:
            return nil // the slot stays invalid and the publication is retried at the next check (10.5 step 4)
        default:
            throw FrameTransportError.displayABI("od_display_session_read_cursor_image", status)
        }
    }

    /// Reads exactly 16 bytes of HELLO from a blocking socket. nil means EOF before a full header.
    private static func readHello(from fd: Int32) throws -> [UInt8]? {
        var buffer = [UInt8](repeating: 0, count: Message.headerLength)
        var got = 0
        while got < buffer.count {
            let n = buffer.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress! + got, $0.count - got, 0) }
            if n > 0 {
                got += n
            } else if n == 0 {
                return nil
            } else if errno == EINTR {
                continue
            } else {
                throw FrameTransportError.channel("recv(HELLO) errno \(errno)")
            }
        }
        return buffer
    }

    private static func readHello(from fd: Int32, timeoutMs: Int32) throws -> [UInt8]? {
        let deadline = DispatchTime.now().uptimeNanoseconds + UInt64(timeoutMs) * 1_000_000
        var buffer = [UInt8](repeating: 0, count: Message.headerLength)
        var got = 0
        while got < buffer.count {
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw FrameTransportError.channel("owner frame HELLO timed out") }
            var descriptor = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            let remaining = Int32(min(100, max(1, (deadline - now + 999_999) / 1_000_000)))
            let ready = Darwin.poll(&descriptor, 1, remaining)
            if ready < 0 {
                if errno == EINTR { continue }
                throw FrameTransportError.channel("owner frame HELLO poll errno \(errno)")
            }
            if ready == 0 { continue }
            if descriptor.revents & Int16(POLLERR | POLLNVAL) != 0 {
                throw FrameTransportError.channel("owner frame peer failed during HELLO")
            }
            let count = buffer.withUnsafeMutableBytes {
                Darwin.recv(fd, $0.baseAddress!.advanced(by: got), $0.count - got, 0)
            }
            if count > 0 { got += count }
            else if count == 0 {
                if got == 0 { return nil }
                throw FrameTransportError.protocolViolation("truncated owner frame HELLO")
            } else if errno != EINTR && errno != EAGAIN && errno != EWOULDBLOCK {
                throw FrameTransportError.channel("owner frame HELLO recv errno \(errno)")
            }
        }
        return buffer
    }

    static func run(_ options: DisplaySmokeOptions) throws {
        let fd = options.socketFD
#if OD_GRAPHICS_LAB
        if let scene = options.profile.graphicsScene {
            try runGraphicsLab(scene: scene, fd: fd, gateFD: options.graphicsLabGateFD)
            return
        }
#endif
        var one: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        // S10-16: the input channel exists only with --input-fd (CLOEXEC and non-blocking are set here).
        let input = try options.inputFD.map { try InputHostChannel(fd: $0, trace: options.inputTrace, protocolVersion: options.inputVersion) }

        var config = od_display_session_config()
        config.abi_version = vmhost_display_abi_version_v1()
        config.struct_size = UInt32(OD_DISPLAY_SESSION_CONFIG_SIZE_V1)
        // Profiles 1/4: pattern; profile 2: one-screen guest probe; profile 16: test-only two-screen guest probe.
        switch options.profile {
        case .probe:
            config.profile = options.screens == 2 ? OD_DISPLAY_PROFILE_STAGE10_TWO_SCREEN_PROBE_TEST.rawValue
                : OD_DISPLAY_PROFILE_STAGE10_PROBE.rawValue
        case .pattern:
            config.profile = options.screens == 2 ? OD_DISPLAY_PROFILE_TWO_SCREENS_TEST.rawValue
                : OD_DISPLAY_PROFILE_TEST_PATTERN.rawValue
#if OD_GRAPHICS_LAB
        case .graphicsA, .graphicsB, .graphicsX86A, .graphicsX86B,
             .graphicsX86AAlt, .graphicsX86BRed, .graphicsX86BReversed,
             .graphicsX86DDI, .graphicsX86DDIRecovery:
            throw FrameTransportError.usage
#endif
        }
        var created: OpaquePointer?
        let createStatus = od_display_session_create(&config, &created)
        guard createStatus == OD_DISPLAY_STATUS_OK.rawValue, let session = created else {
            throw FrameTransportError.displayABI("od_display_session_create", createStatus)
        }
        defer { _ = od_display_session_destroy(session) }

        // The pattern profiles draw at create. The probe has no mode until its guest has run (screen 0 then announces
        // the device limits, `writerLimits`, and the window shows "no signal" until the MODE of the guest arrives).
        let probeRun = options.profile == .probe ? ProbeGuestRun(budget: options.probeBudget) : nil
        if probeRun == nil {
            let initial = try currentMode(session)
            guard initial.flags & vmhost_display_mode_flag_active() != 0 else {
                throw FrameTransportError.hostRefusal("test pattern profile has no active mode")
            }
        }
        // Section 11.3: one object per screen, all created before the first ANNOUNCE. Each screen's maximum is its
        // initial mode, or the device limit for a screen without a mode (`writerLimits`). The notification queue is shared.
        let queue = NotificationQueue()
        // S10-24: the counters of the bounded queue are the observable side of an overflow (a reader that does not read).
        defer { fputs("od-vmhost-smoke: notification queue: \(queue.statistics)\n", stderr) }
        let writers = try makeWriters(session: session, screens: options.screens, queue: queue)
        let writer = writers[0]

        // 6.1: HELLO first (blocking), then everything is non-blocking.
        guard let hello = try readHello(from: fd) else { return }
        guard Array(hello[0..<4]) == Message.magic else {
            throw FrameTransportError.protocolViolation("HELLO has a foreign magic") // closed without reply
        }
        let peerVersion: UInt16 = readLE(hello, 4, as: UInt16.self)
        if peerVersion != Message.version {
            let reply = Message.header(kind: Message.kindVersion, payloadLength: 0)
            _ = reply.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            return
        }
        let kind: UInt16 = readLE(hello, 6, as: UInt16.self)
        let reserved: UInt32 = readLE(hello, 8, as: UInt32.self)
        let length: UInt32 = readLE(hello, 12, as: UInt32.self)
        guard kind == Message.kindHello, reserved == 0, length == 0 else {
            throw FrameTransportError.protocolViolation("malformed HELLO")
        }

        let flags = fcntl(fd, F_GETFL)
        guard flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else {
            throw FrameTransportError.channel("O_NONBLOCK errno \(errno)")
        }
        // 11.4.1: ANNOUNCE of every screen, in screen order, before anything else.
        for announced in writers { try announced.sendAnnounce(on: fd, screenCount: options.screens) }
        for (screen, sending) in writers.enumerated() {
            let mode = try DisplaySmoke.screenMode(session, screen: screen)
            try sending.queueMode(count: mode.mode_change_count, active: mode.flags & 1 != 0,
                                  disabled: mode.flags & 4 != 0, width: mode.width, height: mode.height,
                                  stride: mode.stride, format: mode.format)
        }

        let tickMs = Int32(max(1, 1000 / options.pollHz))
        var gateOpen = !options.holdUntilClaim
        // Each screen's frame by generation (11.5), the only place where the device is read for a frame.
        let publishFromDevice = {
            for (screen, current) in writers.enumerated() {
                let mode = try DisplaySmoke.screenMode(session, screen: screen)
                guard gateOpen, mode.flags & 1 != 0, mode.flags & 2 != 0,
                      mode.generation > current.lastPublishedGeneration else { continue }
                let plain = od_display_mode(abi_version: vmhost_display_abi_version_v1(),
                                            struct_size: UInt32(OD_DISPLAY_MODE_SIZE_V1), width: mode.width,
                                            height: mode.height, stride: mode.stride, format: mode.format,
                                            flags: mode.flags, reserved: 0, generation: mode.generation,
                                            mode_change_count: mode.mode_change_count)
                if try current.publishFrame(session: session, mode: plain) {
                    fputs("od-vmhost-smoke: display-smoke screen \(screen) published generation \(current.lastPublishedGeneration)\n", stderr)
                }
            }
        }
        #if DEBUG
        let faultDriver = options.testFault.map {
            DisplayFaultDriver(fault: $0, windowLifecycleTriggerFD: options.windowLifecycleTriggerFD)
        }
        #endif
        while true {
            // One quantum, then a check no more often than the poll rate (the wait below).
            if let probeRun {
                try probeRun.advance(session: session)
            } else {
                var report = od_display_step_report()
                report.abi_version = vmhost_display_abi_version_v1()
                report.struct_size = UInt32(OD_DISPLAY_STEP_REPORT_SIZE_V1)
                let stepStatus = od_display_session_step(session, 1_000_000, &report)
                guard stepStatus == OD_DISPLAY_STATUS_OK.rawValue else {
                    throw FrameTransportError.displayABI("od_display_session_step", stepStatus)
                }
            }
            // Each screen is checked on its own: its MODE by mode_change_count, its FRAME by generation (11.5).
            for (screen, current) in writers.enumerated() where options.testFault == nil { // the fault hook owns the modes
                let mode = try DisplaySmoke.screenMode(session, screen: screen)
                if mode.mode_change_count != current.queuedMode {
                    try current.queueMode(count: mode.mode_change_count, active: mode.flags & 1 != 0,
                                          disabled: mode.flags & 4 != 0, width: mode.width, height: mode.height,
                                          stride: mode.stride, format: mode.format)
                }
            }
            if !gateOpen, writer.readerHasClaimed { gateOpen = true } // latched
            #if DEBUG
            if let faultDriver {
                try faultDriver.tick(writer: writer, session: session, fd: fd, publishFromDevice: publishFromDevice)
            } else {
                try publishFromDevice()
            }
            #else
            try publishFromDevice()
            #endif
            // S10-14 (10.5): the cursor is checked at the same rate. It is published on its own and never
            // causes a frame slot write, a FRAME or a MODE.
            if let cursor = try cursorSnapshot(session),
               try writer.publishCursor(cursor, readImage: { destination, length in
                try readCursorImage(session, into: destination, length: length)
            }) {
                fputs("od-vmhost-smoke: display-smoke published cursor_seq \(writer.lastPublishedCursorSeq)\n", stderr)
            }
            try writer.flush(fd: fd)

            // 6.5: EOF or any byte from the UI after HELLO ends the connection.
            let events = Int16(POLLIN) | (writer.hasPendingOutput ? Int16(POLLOUT) : 0)
            var descriptors = [pollfd(fd: fd, events: events, revents: 0)]
            if let input, input.isOpen { descriptors.append(pollfd(fd: input.fd, events: input.pollEvents, revents: 0)) }
            // A probe guest that is still running is advanced without waiting; once it has halted (or without a guest) the wait is the poll tick.
            var timeout = (probeRun?.isRunning ?? false) ? 0 : tickMs
            if let input, let due = input.pollTimeoutMs(nowNs: DispatchTime.now().uptimeNanoseconds) {
                timeout = min(timeout, due)
            }
            try pollAll(&descriptors, timeoutMs: timeout)
            // The input channel is serviced first: its errors close only itself (section 8.3) and never end the frame loop.
            if let input {
                let inputEvents = descriptors.count > 1 ? descriptors[1].revents : 0
                input.service(revents: inputEvents, nowNs: DispatchTime.now().uptimeNanoseconds) {
                    guard let current = try? currentMode(session), current.flags & vmhost_display_mode_flag_active() != 0 else {
                        return nil
                    }
                    return InputDisplayMode(
                        modeChangeCount: current.mode_change_count, width: current.width, height: current.height)
                }
            }
            let revents = descriptors[0].revents
            if revents & Int16(POLLIN) != 0 {
                var byte: UInt8 = 0
                let n = Darwin.recv(fd, &byte, 1, Int32(MSG_DONTWAIT))
                if n > 0 { throw FrameTransportError.protocolViolation("bytes from the reader after HELLO") }
                if n == 0 { return } // EOF: normal teardown, status 0
                if errno != EAGAIN, errno != EWOULDBLOCK, errno != EINTR {
                    throw FrameTransportError.channel("recv errno \(errno)") // socket error: status 1
                }
            } else if revents & Int16(POLLERR | POLLNVAL) != 0 {
                throw FrameTransportError.channel("poll reported a socket error") // status 1
            } else if revents & Int16(POLLHUP) != 0 {
                return // peer closed: EOF, status 0
            }
        }
    }

#if OD_GRAPHICS_LAB
    private static func runGraphicsLab(scene: UInt32, fd: Int32, gateFD: Int32?) throws {
        var owner: OpaquePointer?
        var mode = od_display_mode()
        var trace = od_graphics_lab_trace_v1()
        let status: Int32
        if let gateFD {
            guard scene == 3 || scene == 4 else {
                _ = Darwin.close(gateFD)
                throw FrameTransportError.usage
            }
            status = od_graphics_lab_display_begin_gated_v1(scene, gateFD, &owner, &mode, &trace)
            _ = Darwin.close(gateFD)
        } else {
            status = od_graphics_lab_display_begin_v1(scene, &owner, &mode, &trace)
        }
        guard status == 0, let owner else {
            throw FrameTransportError.hostRefusal("graphics-lab begin status \(status)")
        }
        defer { od_graphics_lab_display_destroy_v1(owner) }
        let sceneUsesA = scene == 1 || scene == 3 || scene == 5
        let isDDIProfile = scene == 8 || scene == 9
        let isDDIRecovery = scene == 9
        let expectedDrawFence: UInt32 = isDDIProfile ? 7 : (sceneUsesA ? 0 : 6)
        let expectedPresentFence: UInt32 = isDDIProfile ? 8 : (sceneUsesA ? 3 : 7)
        let expectedEvent: UInt64 = isDDIProfile ? 8 : (sceneUsesA ? 3 : 7)
        let expectedGeneration: UInt64 = isDDIProfile ? 2 : 1
        let isX86 = scene == 3 || scene == 4 || scene == 5 || scene == 6 || scene == 7 || isDDIProfile
        guard trace.scene == scene, mode.width == 800, mode.height == 600, mode.stride == 3200,
              mode.format == Layout.pixelFormatBGRX8888,
              (isX86 ? mode.mode_change_count == 1 : mode.mode_change_count > 0),
              mode.flags & vmhost_display_mode_flag_active() != 0,
              mode.flags & vmhost_display_mode_flag_has_frame() != 0,
              trace.epoch == (isDDIRecovery ? 2 : 1), trace.draw_fence == expectedDrawFence,
              trace.present_fence == expectedPresentFence, trace.event_value == expectedEvent else {
            throw FrameTransportError.hostRefusal("graphics-lab mode or trace mismatch")
        }
        var readStatus: UInt32 = UInt32.max
        let stream = try openOwnerFrameStream(on: fd, mode: mode, helloTimeoutMs: 5_000) { pixels, length, info in
            readStatus = od_graphics_lab_display_read_v1(owner, pixels, length, &info)
            return readStatus
        }
        defer { stream.close() }
        guard readStatus == OD_DISPLAY_STATUS_OK.rawValue,
              stream.writer.lastPublishedGeneration == expectedGeneration else {
            throw FrameTransportError.hostRefusal("graphics-lab frame was not published")
        }
        fputs("OD_GRAPHICS_LAB scene=\(scene) epoch=\(trace.epoch) draw_fence=\(trace.draw_fence) present_fence=\(trace.present_fence) event_value=\(trace.event_value) generation=\(stream.writer.lastPublishedGeneration) mode_change_count=\(mode.mode_change_count) publish_status=0 read_status=\(readStatus)\n", stderr)
        let deadline = DispatchTime.now().uptimeNanoseconds + 30_000_000_000
        while true {
            let now = DispatchTime.now().uptimeNanoseconds
            guard now < deadline else { throw FrameTransportError.channel("graphics-lab viewer did not close before deadline") }
            var descriptor = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            let remainingMs = Int32(min(100, max(1, (deadline - now + 999_999) / 1_000_000)))
            let result = Darwin.poll(&descriptor, 1, remainingMs)
            if result < 0 {
                if errno == EINTR { continue }
                throw FrameTransportError.channel("graphics-lab poll errno \(errno)")
            }
            if result == 0 { continue }
            if descriptor.revents & Int16(POLLHUP | POLLERR | POLLNVAL) != 0 { return }
            if descriptor.revents & Int16(POLLIN) != 0 {
                var byte: UInt8 = 0
                let count = Darwin.recv(fd, &byte, 1, 0)
                if count == 0 { return }
                throw FrameTransportError.protocolViolation("unexpected graphics-lab viewer data")
            }
        }
    }
#endif
}

/// Owns one ODFT socket, writer, and shared-memory mapping across multiple publications.
final class OwnerFrameStream {
    fileprivate let fd: Int32
    fileprivate let writer: FrameTransportWriter
    var statistics: String { writer.statistics }
    private var closed = false

    fileprivate init(fd: Int32, writer: FrameTransportWriter) {
        self.fd = fd
        self.writer = writer
    }

    func close() {
        guard !closed else { return }
        closed = true
        Darwin.close(fd)
    }

    deinit { close() }
}
