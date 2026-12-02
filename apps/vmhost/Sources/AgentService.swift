import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// Host side of the guest agent protocol v1 in VMHost (S11-22, protocols/guest/AGENT_PROTOCOL_V1.md): HELLO and CAPABILITIES,
// PING/PONG presence, TIME_SYNC after HELLO, after RESUME and every 60 s, and the guest shutdown behind control v2 `SHUTDOWN`.
// Clipboard (S11-24) is opt-in and bounded to one outstanding write plus one coalescing latest value.
// File transfer accepts prepared snapshots; control and UI integration are not yet wired.
//
// The service owns no thread and no socket. `service()` is called by the I/O loop of the control v2 mode: it reads what the
// guest wrote into the channel, answers, and runs the timers. Time comes from `AgentClock`, so the unit tests drive it.
// While the machine is not running (before START, paused) the service does nothing: a paused guest sends nothing, and the
// timers of the protocol stand still (section 6: pause is not a break of the channel).

/// Bytes between the host and the guest (the agent channel of the session; a fake in tests).
protocol AgentByteChannel: AnyObject {
    /// Guest to host: up to `maxCount` bytes, never blocks; empty when nothing is queued.
    func readFromGuest(maxCount: Int) throws -> [UInt8]
    /// Host to guest: the number of bytes accepted; the rest is lost (the protocol carries the loss).
    func writeToGuest(_ bytes: [UInt8]) throws -> Int
}

/// A channel backed by an owned session handle. The session owner must release this reference before destroying the session.
protocol AgentChannelReference: AnyObject {
    func close() throws
}

/// A session-owned COM2 reference acquired from the display-session ABI. This is the normal profile-8 path; unlike
/// `TestAgentChannel`, it has no socket, test creation, injection, or drain operations.
final class SessionAgentChannel: AgentByteChannel, AgentChannelReference {
    private var handle: OpaquePointer?

    init(handle: OpaquePointer) { self.handle = handle }

    static func acquire(session: OpaquePointer) throws -> SessionAgentChannel {
        var acquired: OpaquePointer?
        let status = od_display_session_agent_channel_v1(session, &acquired)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw AgentChannelABIError(function: "od_display_session_agent_channel_v1", status: status)
        }
        guard let acquired else {
            throw AgentChannelABIError(function: "od_display_session_agent_channel_v1 returned OK with NULL", status: status)
        }
        return SessionAgentChannel(handle: acquired)
    }

    deinit { try? close() }

    func readFromGuest(maxCount: Int) throws -> [UInt8] {
        guard maxCount > 0 else { return [] }
        guard let handle else { throw AgentChannelABIError(function: "od_agent_channel_read_v1", status: UInt32(OD_AGENT_STATUS_INVALID_HANDLE.rawValue)) }
        var buffer = [UInt8](repeating: 0, count: maxCount)
        var count = 0
        let status = buffer.withUnsafeMutableBufferPointer { od_agent_channel_read_v1(handle, $0.baseAddress, $0.count, &count) }
        guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
            throw AgentChannelABIError(function: "od_agent_channel_read_v1", status: status)
        }
        guard count <= buffer.count else {
            throw AgentChannelABIError(function: "od_agent_channel_read_v1 returned an invalid byte count", status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
        }
        return Array(buffer[..<count])
    }

    func writeToGuest(_ bytes: [UInt8]) throws -> Int {
        guard let handle else { throw AgentChannelABIError(function: "od_agent_channel_write_v1", status: UInt32(OD_AGENT_STATUS_INVALID_HANDLE.rawValue)) }
        var count = 0
        let status = bytes.withUnsafeBufferPointer { od_agent_channel_write_v1(handle, $0.baseAddress, $0.count, &count) }
        guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
            throw AgentChannelABIError(function: "od_agent_channel_write_v1", status: status)
        }
        guard count <= bytes.count else {
            throw AgentChannelABIError(function: "od_agent_channel_write_v1 returned an invalid byte count", status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
        }
        return count
    }

    func close() throws {
        guard let handle else { return }
        self.handle = nil // Release is attempted once even if the ABI reports a failure.
        let status = od_agent_channel_release_v1(handle)
        guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
            throw AgentChannelABIError(function: "od_agent_channel_release_v1", status: status)
        }
    }
}

/// Clocks of `TIME_SYNC` (section 5.3) and of the timers.
protocol AgentClock: AnyObject {
    /// Monotonic nanoseconds that do not go back (timers and `host_mono_ns`).
    var monotonicNs: UInt64 { get }
    /// UTC nanoseconds since 1970-01-01T00:00:00Z without leap seconds; nil when the system clock is before 1970.
    var utcNs: Int64? { get }
}

final class SystemAgentClock: AgentClock {
    var monotonicNs: UInt64 { clock_gettime_nsec_np(CLOCK_MONOTONIC) }

    var utcNs: Int64? {
        var value = timespec()
        guard clock_gettime(CLOCK_REALTIME, &value) == 0, value.tv_sec >= 0 else { return nil }
        let (seconds, overflow) = Int64(value.tv_sec).multipliedReportingOverflow(by: 1_000_000_000)
        guard !overflow else { return nil }
        return seconds + Int64(value.tv_nsec)
    }
}

/// How a guest shutdown ended (S11-22 step 3); the control v2 answer is chosen by `Lifecycle`.
enum AgentShutdownOutcome: Equatable {
    /// `SHUTDOWN_DONE` with the seq of the request.
    case done
    /// No `SHUTDOWN_ACK` after three sends, or no `SHUTDOWN_DONE` within the host timeout.
    case timedOut
    /// The agent refused: `SHUTDOWN_ACK` status 1, 2 or 4 (`ackStatus`, `osError`), or an `ERROR` for the request
    /// (`ackStatus` 0, `osError` = the `ERROR` code).
    case refused(ackStatus: UInt16, osError: UInt32)
}

/// What the agent link offers to the state machine of control v2.
protocol GuestAgentLink: AnyObject {
    /// An agent is present (accepted `HELLO`, not silent for 30 s) and has the `SHUTDOWN` capability enabled.
    var canShutdown: Bool { get }
    func machineStarted()
    func machinePaused()
    func machineResumed()
    /// Sends `SHUTDOWN_REQUEST`; the outcome comes from `service()`.
    func beginShutdown()
    /// `STOP` while `SHUTDOWN` is in flight: the wait ends without an outcome.
    func cancelShutdown()
}

struct AgentServiceCounters: Equatable {
    var framesReceived: UInt64 = 0
    var framesSent: UInt64 = 0
    var bytesRefusedByChannel: UInt64 = 0
    var errorsSent: UInt64 = 0
    /// Section 7 step 6: frames with an unknown (or wrong-direction) type and with an unsupported version.
    var unknownType: UInt64 = 0
    var unsupportedVersion: UInt64 = 0
    var errorsReceived: UInt64 = 0
    var lastErrorReceived: UInt16 = 0
    var hellosAccepted: UInt64 = 0
    var agentLost: UInt64 = 0
    var pingsSent: UInt64 = 0
    var pongsReceived: UInt64 = 0
    var timeSyncsSent: UInt64 = 0
    var timeSyncAcks: UInt64 = 0
    var timeSyncUnanswered: UInt64 = 0
    var lastTimeSyncStatus: UInt32?
    var lastTimeSyncOffsetNs: Int64 = 0
    var shutdownRequestsSent: UInt64 = 0
    var shutdownAcksAccepted: UInt64 = 0
    var shutdownDoneAccepted: UInt64 = 0
    var lastShutdownSeq: UInt32?
    var unmatchedReplies: UInt64 = 0
    var clipboardSetsSent: UInt64 = 0
    var clipboardAcks: UInt64 = 0
    var clipboardAckFailures: UInt64 = 0
    var clipboardTimeouts: UInt64 = 0
    var clipboardChangesAccepted: UInt64 = 0
    var clipboardEchoesSuppressed: UInt64 = 0
    var lastClipboardAckStatus: UInt16?
}

/// Exact host fields accepted by the narrow S11-23 profile-32 guest fixture.
/// This is retained only by the in-process service so Lifecycle can compare
/// the same session's fixed guest-RAM record before it destroys that session.
struct Stage11AgentProbeCapabilities: Equatable {
    let selectedVersion: UInt16
    let enabledBits: UInt32
    let maxPayload: UInt32
    let timeSyncPeriodS: UInt32
    let hostSessionID: UInt64
}

struct Stage11AgentProbeTimeSync: Equatable {
    let hostUTCNs: Int64
    let hostMonoNs: UInt64
    let reason: UInt32
}

final class AgentService: GuestAgentLink {
    struct Configuration {
        /// Capability bits the host may enable (section 5.1); `CLIPBOARD` remains opt-in.
        var allowedBits: UInt32 = AgentCapability.shutdown | AgentCapability.timeSet
        var clipboardSyncEnabled = false
        /// `host_timeout_ms` of `SHUTDOWN_REQUEST` and the wait for `SHUTDOWN_DONE`: 90 000 (hypothesis of S11-22).
        var shutdownTimeoutMs: UInt32 = 90_000
        /// `time_sync_period_s` of `CAPABILITIES` (60 in v1).
        var timeSyncPeriodS: UInt32 = 60
        /// `host_session_id`: random, non-zero, chosen at process start; not a secret.
        var hostSessionID: UInt64 = UInt64.random(in: 1...UInt64.max)
    }

    /// Section 9 (hypotheses until a measurement): `T_REPLY`, PING period, absence after silence, retries of SHUTDOWN_REQUEST.
    static let replyTimeoutNs: UInt64 = 5_000_000_000
    static let pingPeriodNs: UInt64 = 10_000_000_000
    static let absentAfterNs: UInt64 = 30_000_000_000
    static let shutdownSends = 3
    /// Host receive limit declared in `CAPABILITIES`.
    static let hostMaxPayload = UInt32(AgentProtocol.maxPayload)
    private static let readChunk = 4_096
    private static let outboundQueueLimit = 262_144

    private struct PendingTimeSync { let seq: UInt32; var deadlineNs: UInt64 }

    private struct ShutdownWait {
        let seq: UInt32
        var acked = false
        var sends = 1
        var ackDeadlineNs: UInt64
        var doneDeadlineNs: UInt64
    }

    enum FileTransferOutcome: Equatable {
        case saved(String), rejected(UInt16), failed(UInt16), cancelled, timedOut, interrupted
    }

    private struct FileTransfer {
        let id: UInt64
        let bytes: [UInt8]
        let crc: UInt32
        var offset = 0
        var chunkSize: Int
        var frame: AgentFrame
        var sends = 1
        var deadlineNs: UInt64?
    }

    private struct PendingClipboard { let seq: UInt32; let value: ControlV2Clipboard; var deadlineNs: UInt64 }
    private struct CachedClipboardSetReply { let seq: UInt32; let frame: AgentFrame }
    private struct OutboundFrame {
        let bytes: [UInt8]
        var offset: Int
        var clipboardValueSent: ControlV2Clipboard?
        var clipboardSequence: UInt32?
        var clipboardChangeAfterWrite: ControlV2Clipboard?
        var fileSequence: UInt32? = nil
    }

    private let channel: AgentByteChannel
    private var configuration: Configuration
    private let timeSource: AgentClock
    private var parser = AgentStreamParser()
    private(set) var counters = AgentServiceCounters()
    private(set) var stage11ProbeCapabilitiesSent: Stage11AgentProbeCapabilities?
    private(set) var stage11ProbeTimeSyncSent: Stage11AgentProbeTimeSync?

    private var active = false
    private var pausedAtNs: UInt64?
    private(set) var present = false
    private(set) var enabledBits: UInt32 = 0
    private(set) var capabilityEventRevision: UInt64 = 0
    private(set) var agentMaxPayload = UInt32(AgentProtocol.preHelloMaxPayload)
    private(set) var agentBuild = ""
    private var nextSeq: UInt32 = 1
    private var nextPingNonce: UInt64 = 1
    private var lastValidFrameNs: UInt64 = 0
    private var nextPingNs: UInt64 = 0
    private var nextTimeSyncNs: UInt64 = 0
    private var pendingTimeSync: PendingTimeSync?
    private var shutdown: ShutdownWait?
    private var outcomes: [AgentShutdownOutcome] = []
    private var queuedClipboard: ControlV2Clipboard?
    private var clipboardQueuedSeq: UInt32?
    private var pendingClipboard: PendingClipboard?
    private var lastClipboardSetReply: CachedClipboardSetReply?
    private var clipboardChanges: [ControlV2Clipboard] = []
    private var lastHostClipboard: ControlV2Clipboard?
    private var lastGuestClipboard: ControlV2Clipboard?
    private var outboundFrames: [OutboundFrame] = []
    private var fileTransfer: FileTransfer?
    private(set) var fileTransferOutcome: FileTransferOutcome?
    private(set) var fileTransferFinalProgress: (completed: Int, total: Int) = (0, 0)
    var fileTransferAwaitingGuest: Bool { fileTransfer?.frame.type == AgentFrameType.fileDone.rawValue }
    func takeFileTransferOutcome() -> FileTransferOutcome? {
        defer { fileTransferOutcome = nil }
        return fileTransferOutcome
    }
    var fileTransferProgress: (completed: Int, total: Int)? {
        fileTransfer.map { ($0.offset, $0.bytes.count) }
    }
    private var outboundBytes = 0
    /// A failure of the channel ABI during a send started by `Lifecycle` (`beginShutdown`, `machineResumed`), which cannot
    /// throw: it is thrown by the next `service()`, as every other channel failure (a host failure, not a guest error).
    private var deferredChannelError: Error?

    init(channel: AgentByteChannel, configuration: Configuration = Configuration(), clock: AgentClock = SystemAgentClock()) {
        self.channel = channel
        self.configuration = configuration
        self.timeSource = clock
    }

    var streamCounters: AgentStreamCounters { parser.counters }
    var shutdownInFlight: Bool { shutdown != nil }
    var hostSessionID: UInt64 { configuration.hostSessionID }
    var stage11ProbeShutdownTimeoutMs: UInt32 { configuration.shutdownTimeoutMs }

    // MARK: GuestAgentLink

    /// Also true only while the 30 s of silence have not run out (absence is otherwise noticed at the next `service()`).
    var canShutdown: Bool {
        present && enabledBits & AgentCapability.shutdown != 0 && timeSource.monotonicNs < lastValidFrameNs + Self.absentAfterNs
    }

    var canClipboard: Bool {
        active && pausedAtNs == nil && present && configuration.clipboardSyncEnabled &&
            enabledBits & AgentCapability.clipboard != 0 && timeSource.monotonicNs < lastValidFrameNs + Self.absentAfterNs
    }

    /// A paused session retains its negotiated capability and suspends the absence timer.
    var canAcceptFileDrop: Bool {
        let reference = pausedAtNs ?? timeSource.monotonicNs
        return active && present && enabledBits & AgentCapability.fileDrop != 0 &&
            reference >= lastValidFrameNs && reference - lastValidFrameNs < Self.absentAfterNs
    }

    var maxClipboardTextBytes: Int { max(0, min(60_000, Int(agentMaxPayload) - 8)) }

    /// Control-v2 status only exposes capabilities while this service owns a live machine/agent connection.
    var advertisedControlBits: UInt32 { active && present ? enabledBits : 0 }

    /// Accepts a bounded latest-value queue. Success means VMHost accepted the value, not that the guest wrote it.
    func enqueueClipboard(_ value: ControlV2Clipboard) -> Bool {
        let encodedFrameBytes = value.text.count + 8 + AgentProtocol.headerLength
        guard canClipboard, value.validate() == nil, value.text.count <= maxClipboardTextBytes,
              outboundBytes + encodedFrameBytes <= Self.outboundQueueLimit else { return false }
        if value.text == lastGuestClipboard?.text {
            counters.clipboardEchoesSuppressed += 1
            return true
        }
        queuedClipboard = value
        return true
    }

    func takeClipboardChanges() -> [ControlV2Clipboard] {
        defer { clipboardChanges.removeAll(keepingCapacity: true) }
        return clipboardChanges
    }

    var pendingClipboardChange: ControlV2Clipboard? { clipboardChanges.first }
    func takeClipboardChange() -> ControlV2Clipboard? {
        guard !clipboardChanges.isEmpty else { return nil }
        return clipboardChanges.removeFirst()
    }

    func configureClipboardSync(_ enabled: Bool) {
        configuration.clipboardSyncEnabled = enabled
        if enabled { configuration.allowedBits |= AgentCapability.clipboard }
        else {
            configuration.allowedBits &= ~AgentCapability.clipboard
            queuedClipboard = nil
            pendingClipboard = nil
            clipboardQueuedSeq = nil
            clipboardChanges.removeAll(keepingCapacity: true)
            lastHostClipboard = nil
            lastGuestClipboard = nil
            removeUnstartedHostClipboardWrites()
        }
    }

    /// Prepare on a worker, before entering the service/control loop: CRC runs over the entire snapshot.
    struct PreparedFileTransfer {
        fileprivate let nameBytes: [UInt8]
        fileprivate let bytes: [UInt8]
        fileprivate let crc: UInt32
        var byteCount: Int { bytes.count }

        static func prepare(name: String, bytes: [UInt8]) -> PreparedFileTransfer? {
            let nameBytes = Array(name.utf8)
            guard (1...255).contains(nameBytes.count), AgentService.validFileName(name),
                  bytes.count <= 16_777_216 else { return nil }
            return PreparedFileTransfer(nameBytes: nameBytes, bytes: bytes, crc: AgentCRC32.checksum(bytes))
        }
    }

    /// Adopts an immutable prepared snapshot; no host path enters the wire protocol.
    func beginFileTransfer(_ prepared: PreparedFileTransfer) throws -> Bool {
        guard active, pausedAtNs == nil, present, enabledBits & AgentCapability.fileDrop != 0,
              timeSource.monotonicNs < lastValidFrameNs + Self.absentAfterNs, fileTransfer == nil else { return false }
        let id = UInt64.random(in: 1...UInt64.max)
        let chunkSize = min(4096, Int(min(agentMaxPayload, Self.hostMaxPayload)) - 20)
        var payload: [UInt8] = []
        payload.appendLE(id); payload.appendLE(UInt64(prepared.bytes.count)); payload.appendLE(UInt32(chunkSize))
        payload.appendLE(UInt16(prepared.nameBytes.count)); payload.appendLE(UInt16(0)); payload += prepared.nameBytes
        let frame = AgentFrame(type: .fileOffer, seq: takeSeq(), payload: payload)
        fileTransferOutcome = nil
        fileTransfer = FileTransfer(id: id, bytes: prepared.bytes, crc: prepared.crc, chunkSize: chunkSize, frame: frame)
        try sendFileFrame(frame)
        return true
    }

    func cancelFileTransfer() throws {
        guard let transfer = fileTransfer else { return }
        finishFileTransfer(.cancelled)
        if present { try sendFileCancel(id: transfer.id, reason: 1) }
    }

    func cancelFileTransferDeferred() { deferring { try cancelFileTransfer() } }

    func machineStarted() {
        active = true
        pausedAtNs = nil
    }

    func machinePaused() {
        guard active, pausedAtNs == nil else { return }
        pausedAtNs = timeSource.monotonicNs
    }

    /// Timers continue with the time they had left (section 6), then `TIME_SYNC` reason 2 (section 5.3).
    func machineResumed() {
        guard active, let pausedAt = pausedAtNs else { return }
        pausedAtNs = nil
        let now = timeSource.monotonicNs
        let delta = now >= pausedAt ? now - pausedAt : 0
        lastValidFrameNs += delta
        nextPingNs += delta
        nextTimeSyncNs += delta
        pendingTimeSync?.deadlineNs += delta
        pendingClipboard?.deadlineNs += delta
        if let deadline = fileTransfer?.deadlineNs { fileTransfer?.deadlineNs = deadline + delta }
        shutdown?.ackDeadlineNs += delta
        shutdown?.doneDeadlineNs += delta
        parser.shiftClock(by: delta)
        if present, enabledBits & AgentCapability.timeSet != 0 { deferring { try sendTimeSync(reason: 2, now: now) } }
    }

    func beginShutdown() {
        guard shutdown == nil else { return }
        let now = timeSource.monotonicNs
        let seq = takeSeq()
        shutdown = ShutdownWait(seq: seq, ackDeadlineNs: now + Self.replyTimeoutNs,
                                doneDeadlineNs: now + UInt64(configuration.shutdownTimeoutMs) * 1_000_000)
        counters.lastShutdownSeq = seq
        deferring { try sendShutdownRequest(seq: seq) }
    }

    func cancelShutdown() { shutdown = nil }

    /// Stops protocol timers and releases an owned session reference, if this channel has one.
    func close() throws {
        active = false
        pausedAtNs = nil
        shutdown = nil
        finishFileTransfer(.interrupted)
        if let reference = channel as? AgentChannelReference { try reference.close() }
    }

    private func deferring(_ body: () throws -> Void) {
        do { try body() } catch { if deferredChannelError == nil { deferredChannelError = error } }
    }

    // MARK: service

    /// Reads the guest, answers, runs the timers. Returns the shutdown outcomes that occurred (at most one per request).
    /// A throw is a failure of the channel ABI: a host fault, not a guest error.
    func service() throws -> [AgentShutdownOutcome] {
        if let error = deferredChannelError {
            deferredChannelError = nil
            throw error
        }
        guard active, pausedAtNs == nil else { return [] }
        var budget = 16
        while budget > 0, parser.room > 0 {
            let bytes = try channel.readFromGuest(maxCount: min(Self.readChunk, parser.room))
            if bytes.isEmpty { break }
            parser.append(bytes, nowNs: timeSource.monotonicNs)
            budget -= 1
        }
        while let parsed = parser.next(nowNs: timeSource.monotonicNs) {
            switch parsed {
            case .frame(let frame): try handle(frame)
            case .tooLarge(let seq, let type, let limit):
                if type == AgentFrameType.clipboardSet.rawValue {
                    try sendClipboardSetError(.payloadTooLarge, seq: seq, detail: limit)
                } else {
                    try sendError(.payloadTooLarge, seq: seq, offendingType: type, detail: limit)
                }
            }
        }
        try flushClipboardWrite(now: timeSource.monotonicNs)
        try runTimers(now: timeSource.monotonicNs)
        try flushOutbound(now: timeSource.monotonicNs)
        defer { outcomes.removeAll() }
        return outcomes
    }

    /// The earliest moment `service()` has work without new bytes; nil when nothing is scheduled.
    func nextDeadlineNs() -> UInt64? {
        guard active, pausedAtNs == nil else { return nil }
        var deadlines: [UInt64] = []
        if let byte = parser.byteDeadline() { deadlines.append(byte) }
        if present {
            deadlines.append(lastValidFrameNs + Self.absentAfterNs)
            deadlines.append(nextPingNs)
            if enabledBits & AgentCapability.timeSet != 0 { deadlines.append(nextTimeSyncNs) }
        }
        if let pendingTimeSync { deadlines.append(pendingTimeSync.deadlineNs) }
        if let pendingClipboard { deadlines.append(pendingClipboard.deadlineNs) }
        if let deadline = fileTransfer?.deadlineNs { deadlines.append(deadline) }
        if !outboundFrames.isEmpty { deadlines.append(timeSource.monotonicNs + 1_000_000) }
        if queuedClipboard != nil, pendingClipboard == nil, clipboardQueuedSeq == nil { deadlines.append(timeSource.monotonicNs) }
        if let shutdown {
            deadlines.append(shutdown.doneDeadlineNs)
            if !shutdown.acked { deadlines.append(shutdown.ackDeadlineNs) }
        }
        return deadlines.min()
    }

    // MARK: frames from the agent (sections 5, 7 step 5, 8)

    private func handle(_ frame: AgentFrame) throws {
        counters.framesReceived += 1
        // The type field has the same place in every version, so an ERROR of any version gets no answer (section 8).
        if frame.type == AgentFrameType.error.rawValue, frame.version != AgentProtocol.version {
            counters.unsupportedVersion += 1
            return
        }
        guard frame.version == AgentProtocol.version else {
            counters.unsupportedVersion += 1
            return try sendError(.unsupportedVersion, seq: frame.seq, offendingType: frame.type, detail: UInt32(AgentProtocol.version))
        }
        guard let type = AgentFrameType(rawValue: frame.type), type.isAgentToHost else {
            counters.unknownType += 1
            return try sendError(.unsupportedType, seq: frame.seq, offendingType: frame.type, detail: 0)
        }
        let now = timeSource.monotonicNs
        if type == .error {
            // No answer to an ERROR (section 8); it ends the wait for the request it names.
            guard frame.payload.count == 8 else { return }
            let code = frame.payload.readLE(UInt16.self, at: 0)
            counters.errorsReceived += 1
            counters.lastErrorReceived = code
            if present { lastValidFrameNs = now }
            // The seq counters of the sides are independent (section 3): the offending type tells which request is meant.
            let offending = frame.payload.readLE(UInt16.self, at: 2)
            if let pending = pendingTimeSync, pending.seq == frame.seq, offending == AgentFrameType.timeSync.rawValue {
                pendingTimeSync = nil
            }
            if let pending = pendingClipboard, pending.seq == frame.seq, offending == AgentFrameType.clipboardSet.rawValue {
                pendingClipboard = nil
                counters.clipboardAckFailures += 1
            }
            if let wait = shutdown, wait.seq == frame.seq, offending == AgentFrameType.shutdownRequest.rawValue {
                shutdown = nil
                outcomes.append(.refused(ackStatus: 0, osError: UInt32(code)))
            }
            if let transfer = fileTransfer, transfer.frame.seq == frame.seq, transfer.frame.type == offending {
                finishFileTransfer(.failed(code))
                try sendFileCancel(id: transfer.id, reason: 3)
            }
            return
        }
        guard present || type == .hello else {
            return try sendError(.notReady, seq: frame.seq, offendingType: frame.type, detail: 0)
        }
        switch type {
        case .hello: try acceptHello(frame, now: now)
        case .ping:
            guard try expectLength(frame, 8) else { return }
            lastValidFrameNs = now
            try send(AgentFrame(type: .pong, seq: frame.seq, payload: frame.payload))
        case .pong:
            guard try expectLength(frame, 8) else { return }
            lastValidFrameNs = now
            counters.pongsReceived += 1
        case .timeSyncAck: try acceptTimeSyncAck(frame, now: now)
        case .shutdownAck: try acceptShutdownAck(frame, now: now)
        case .shutdownDone: try acceptShutdownDone(frame, now: now)
        case .clipboardSet: try acceptClipboard(frame, now: now)
        case .clipboardAck:
            guard try expectLength(frame, 8), try reservedZero(frame, 6..<8) else { return }
            let status = frame.payload.readLE(UInt16.self, at: 4)
            guard status <= 4 else { return try invalid(frame, offset: 4) }
            lastValidFrameNs = now
            guard let pending = pendingClipboard, pending.seq == frame.seq,
                  pending.value.generation == frame.payload.readLE(UInt32.self, at: 0) else {
                counters.unmatchedReplies += 1
                return
            }
            pendingClipboard = nil
            counters.clipboardAcks += 1
            counters.lastClipboardAckStatus = status
            if status != 0 { counters.clipboardAckFailures += 1 }
        case .fileOfferReply:
            guard try expectLength(frame, 16) else { return }
            let transferID = frame.payload.readLE(UInt64.self, at: 0)
            let status = frame.payload.readLE(UInt16.self, at: 8)
            let chunkSize = frame.payload.readLE(UInt32.self, at: 12)
            guard transferID != 0 else { return try invalid(frame, offset: 0) }
            guard status <= 6 else { return try invalid(frame, offset: 8) }
            guard try reservedZero(frame, 10..<12) else { return }
            if status == 0 {
                let maxChunk = min(UInt32(16_384), min(agentMaxPayload, Self.hostMaxPayload) - 20)
                guard chunkSize >= 1, chunkSize <= maxChunk else { return try invalid(frame, offset: 12) }
            } else {
                guard chunkSize == 0 else { return try invalid(frame, offset: 12) }
            }
            lastValidFrameNs = now
            guard let transfer = fileTransfer, transfer.id == transferID, transfer.frame.seq == frame.seq,
                  transfer.frame.type == AgentFrameType.fileOffer.rawValue else { counters.unmatchedReplies += 1; return }
            if status != 0 { finishFileTransfer(.rejected(status)); return }
            guard Int(chunkSize) <= transfer.chunkSize else { return try invalid(frame, offset: 12) }
            fileTransfer?.chunkSize = Int(chunkSize)
            try sendNextFileFrame()
        case .fileChunkAck:
            guard try expectLength(frame, 24) else { return }
            guard frame.payload.readLE(UInt16.self, at: 16) <= 3 else { return try invalid(frame, offset: 16) }
            guard try reservedZero(frame, 18..<24) else { return }
            lastValidFrameNs = now
            let id = frame.payload.readLE(UInt64.self, at: 0)
            let offset = frame.payload.readLE(UInt64.self, at: 8)
            let status = frame.payload.readLE(UInt16.self, at: 16)
            guard let transfer = fileTransfer, transfer.id == id, transfer.frame.seq == frame.seq,
                  transfer.frame.type == AgentFrameType.fileChunk.rawValue else { counters.unmatchedReplies += 1; return }
            guard offset <= UInt64(transfer.bytes.count) else { return try invalid(frame, offset: 8) }
            if status >= 2 {
                finishFileTransfer(.failed(status))
                if status == 2 { try sendFileCancel(id: transfer.id, reason: 3) }
                return
            }
            if status == 0 {
                let sent = Int(transfer.frame.payload.readLE(UInt32.self, at: 16))
                guard offset == UInt64(transfer.offset + sent) else { return try invalid(frame, offset: 8) }
            }
            fileTransfer?.offset = Int(offset)
            try sendNextFileFrame()
        case .fileResult:
            guard frame.payload.count >= 16 else { return try invalid(frame, offset: 0) }
            let transferID = frame.payload.readLE(UInt64.self, at: 0)
            let status = frame.payload.readLE(UInt16.self, at: 8)
            let nameLength = Int(frame.payload.readLE(UInt16.self, at: 10))
            guard nameLength <= 255, frame.payload.count == 16 + nameLength else { return try invalid(frame, offset: 10) }
            guard transferID != 0 else { return try invalid(frame, offset: 0) }
            guard status <= 5 else { return try invalid(frame, offset: 8) }
            guard try reservedZero(frame, 12..<16) else { return }
            if status != 0 {
                guard nameLength == 0 else { return try invalid(frame, offset: 10) }
            } else {
                let nameBytes = Array(frame.payload[16...])
                guard let name = String(bytes: nameBytes, encoding: .utf8), Self.validFileName(name) else {
                    return try invalid(frame, offset: 16)
                }
            }
            lastValidFrameNs = now
            guard let transfer = fileTransfer, transfer.id == transferID, transfer.frame.seq == frame.seq,
                  transfer.frame.type == AgentFrameType.fileDone.rawValue else { counters.unmatchedReplies += 1; return }
            if status == 0 { finishFileTransfer(.saved(String(decoding: frame.payload[16...], as: UTF8.self))) }
            else { finishFileTransfer(.failed(status)) }
        case .fileCancel:
            // A FILE_CANCEL with an unknown transfer_id is ignored (section 5.6); no transfer exists before S11-25.
            guard try expectLength(frame, 16) else { return }
            let reason = frame.payload.readLE(UInt16.self, at: 8)
            guard (1...3).contains(reason) else { return try invalid(frame, offset: 8) }
            guard try reservedZero(frame, 10..<16) else { return }
            lastValidFrameNs = now
            if fileTransfer?.id == frame.payload.readLE(UInt64.self, at: 0) { finishFileTransfer(.cancelled) }
        case .error, .capabilities, .timeSync, .shutdownRequest, .fileOffer, .fileChunk, .fileDone:
            break // handled above (ERROR) or refused by direction
        }
    }

    private func acceptHello(_ frame: AgentFrame, now: UInt64) throws {
        let hello: AgentHello
        switch AgentHello.parse(frame.payload) {
        case .success(let value): hello = value
        case .failure(let violation): return try invalid(frame, offset: violation.offset)
        }
        guard (hello.protoMin...hello.protoMax).contains(AgentProtocol.version) else {
            return try sendError(.unsupportedVersion, seq: frame.seq, offendingType: frame.type, detail: UInt32(AgentProtocol.version))
        }
        // A new HELLO is a restart of the agent or the guest (section 5.1), also after the agent was found absent: what was in
        // flight is interrupted, and a pending SHUTDOWN is not confirmed: its request is sent again to the new agent (with the
        // full host_timeout_ms; the wait still ends at the deadline counted from the first send).
        resetClipboardSession()
        finishFileTransfer(.interrupted)
        pendingTimeSync = nil
        if var wait = shutdown {
            wait.acked = false
            wait.sends = 0
            wait.ackDeadlineNs = now
            shutdown = wait
        }
        present = true
        counters.hellosAccepted += 1
        enabledBits = hello.capabilityBits & configuration.allowedBits
        agentMaxPayload = hello.maxPayload
        capabilityEventRevision &+= 1
        agentBuild = hello.build
        parser.receiveLimit = Int(Self.hostMaxPayload)
        lastValidFrameNs = now
        nextPingNs = now + Self.pingPeriodNs
        let capabilities = Stage11AgentProbeCapabilities(selectedVersion: AgentProtocol.version, enabledBits: enabledBits,
                                                         maxPayload: Self.hostMaxPayload,
                                                         timeSyncPeriodS: configuration.timeSyncPeriodS,
                                                         hostSessionID: configuration.hostSessionID)
        try send(AgentFrame(type: .capabilities, seq: frame.seq, payload: AgentPayload.capabilities(
            selectedVersion: capabilities.selectedVersion, enabledBits: capabilities.enabledBits,
            maxPayload: capabilities.maxPayload, timeSyncPeriodS: capabilities.timeSyncPeriodS,
            hostSessionID: capabilities.hostSessionID)))
        stage11ProbeCapabilitiesSent = capabilities
        if enabledBits & AgentCapability.timeSet != 0 { try sendTimeSync(reason: 1, now: now) }
    }

    private func acceptTimeSyncAck(_ frame: AgentFrame, now: UInt64) throws {
        guard try expectLength(frame, 16) else { return }
        let status = frame.payload.readLE(UInt32.self, at: 0)
        guard status <= 5 else { return try invalid(frame, offset: 0) }
        guard try reservedZero(frame, 4..<8) else { return }
        lastValidFrameNs = now
        guard let pending = pendingTimeSync, pending.seq == frame.seq else {
            counters.unmatchedReplies += 1
            return
        }
        pendingTimeSync = nil
        counters.timeSyncAcks += 1
        counters.lastTimeSyncStatus = status
        counters.lastTimeSyncOffsetNs = Int64(bitPattern: frame.payload.readLE(UInt64.self, at: 8))
    }

    private func acceptShutdownAck(_ frame: AgentFrame, now: UInt64) throws {
        guard try expectLength(frame, 8) else { return }
        let status = frame.payload.readLE(UInt16.self, at: 0)
        guard status <= 4 else { return try invalid(frame, offset: 0) }
        guard try reservedZero(frame, 2..<4) else { return }
        lastValidFrameNs = now
        guard var wait = shutdown, wait.seq == frame.seq else {
            counters.unmatchedReplies += 1
            return
        }
        switch status {
        case 0, 3: // accepted, or a shutdown is already going on: wait for DONE
            wait.acked = true
            shutdown = wait
            counters.shutdownAcksAccepted += 1
        default: // 1 no privilege, 2 OS error, 4 disabled
            shutdown = nil
            outcomes.append(.refused(ackStatus: status, osError: frame.payload.readLE(UInt32.self, at: 4)))
        }
    }

    private func acceptShutdownDone(_ frame: AgentFrame, now: UInt64) throws {
        guard try expectLength(frame, 8) else { return }
        guard frame.payload.readLE(UInt32.self, at: 0) == 1 else { return try invalid(frame, offset: 0) }
        guard try reservedZero(frame, 4..<8) else { return }
        lastValidFrameNs = now
        guard let wait = shutdown, wait.seq == frame.seq else {
            counters.unmatchedReplies += 1
            return
        }
        // DONE ends the wait even when its ACK was lost.
        shutdown = nil
        counters.shutdownDoneAccepted += 1
        outcomes.append(.done)
    }

    /// `CLIPBOARD_SET` from the agent; accepted text is surfaced only after it passes validation and is acknowledged.
    private func acceptClipboard(_ frame: AgentFrame, now: UInt64) throws {
        if frame.seq == 0 {
            // Section 3 reserves zero for replies to a rejected zero-sequence frame; it can never start an operation.
            return try rejectClipboardSet(frame, offset: 0)
        }
        if let cached = lastClipboardSetReply, cached.seq == frame.seq {
            // Section 3: only the most recent request of each type is retained. Replaying the reply must not
            // repeat clipboard state changes or publish another CLIPBOARD_CHANGED event.
            lastValidFrameNs = now
            if cached.frame.type == AgentFrameType.error.rawValue { counters.errorsSent += 1 }
            try send(cached.frame)
            return
        }

        let payload = frame.payload
        guard payload.count >= 8 else { return try rejectClipboardSet(frame, offset: 0) }
        let generation = payload.readLE(UInt32.self, at: 0)
        guard generation >= 1 else { return try rejectClipboardSet(frame, offset: 0) }
        let textLength = Int(payload.readLE(UInt32.self, at: 4))
        guard payload.count == 8 + textLength else { return try rejectClipboardSet(frame, offset: 4) }
        lastValidFrameNs = now
        let text = Array(payload[8...])
        var status: UInt16
        var change: ControlV2Clipboard?
        if textLength > 60_000 {
            status = 2
        } else if text.contains(0) || String(bytes: text, encoding: .utf8) == nil {
            status = 3
        } else if !canClipboard {
            status = 1
        } else {
            let value = ControlV2Clipboard(generation: generation, text: text)
            // Generations belong to independent sender sequences. Echo detection is by text bytes; the received
            // generation still belongs to this guest request and is repeated unchanged in CLIPBOARD_ACK.
            if text == lastHostClipboard?.text || text == lastGuestClipboard?.text {
                counters.clipboardEchoesSuppressed += 1
                status = 0
            } else {
                change = value
                status = 0
                lastHostClipboard = nil
                lastGuestClipboard = value
            }
        }
        var reply: [UInt8] = []
        reply.append(contentsOf: payload[0..<4])
        reply.append(UInt8(status & 0xFF))
        reply.append(UInt8(status >> 8))
        reply.append(contentsOf: [0, 0])
        let response = AgentFrame(type: .clipboardAck, seq: frame.seq, payload: reply)
        lastClipboardSetReply = CachedClipboardSetReply(seq: frame.seq, frame: response)
        try send(response, clipboardChangeAfterWrite: change)
    }

    private func rejectClipboardSet(_ request: AgentFrame, offset: UInt32) throws {
        try sendClipboardSetError(.invalidPayload, seq: request.seq, detail: offset)
    }

    private func sendClipboardSetError(_ code: AgentErrorCode, seq: UInt32, detail: UInt32) throws {
        let response = AgentFrame(type: .error, seq: seq,
                                  payload: AgentPayload.error(code: code,
                                                              offendingType: AgentFrameType.clipboardSet.rawValue,
                                                              detail: detail))
        lastClipboardSetReply = CachedClipboardSetReply(seq: seq, frame: response)
        counters.errorsSent += 1
        try send(response)
    }

    private func sendFileFrame(_ frame: AgentFrame) throws {
        try enqueue(frame)
        outboundFrames[outboundFrames.count - 1].fileSequence = frame.seq
        try flushOutbound(now: timeSource.monotonicNs)
    }

    private func sendNextFileFrame() throws {
        guard var transfer = fileTransfer else { return }
        var payload: [UInt8] = []
        payload.appendLE(transfer.id)
        let type: AgentFrameType
        if transfer.offset == transfer.bytes.count {
            type = .fileDone
            payload.appendLE(UInt64(transfer.bytes.count)); payload.appendLE(transfer.crc); payload.appendLE(UInt32(0))
        } else {
            type = .fileChunk
            let end = min(transfer.offset + transfer.chunkSize, transfer.bytes.count)
            payload.appendLE(UInt64(transfer.offset)); payload.appendLE(UInt32(end - transfer.offset))
            payload += transfer.bytes[transfer.offset..<end]
        }
        let frame = AgentFrame(type: type, seq: takeSeq(), payload: payload)
        transfer.frame = frame; transfer.sends = 1; transfer.deadlineNs = nil
        fileTransfer = transfer
        try sendFileFrame(frame)
    }

    private func sendFileCancel(id: UInt64, reason: UInt16) throws {
        var payload: [UInt8] = []
        payload.appendLE(id); payload.appendLE(reason); payload += [UInt8](repeating: 0, count: 6)
        let frame = AgentFrame(type: .fileCancel, seq: takeSeq(), payload: payload)
        if pausedAtNs != nil { try enqueue(frame) } else { try send(frame) }
    }

    private func finishFileTransfer(_ outcome: FileTransferOutcome) {
        guard let transfer = fileTransfer else { return }
        fileTransferFinalProgress = (transfer.offset, transfer.bytes.count)
        fileTransfer = nil
        fileTransferOutcome = outcome
        var retained: [OutboundFrame] = []
        for var frame in outboundFrames {
            if frame.fileSequence != nil {
                if frame.offset == 0 { outboundBytes -= frame.bytes.count; continue }
                frame.fileSequence = nil
            }
            retained.append(frame)
        }
        outboundFrames = retained
    }

    // MARK: timers

    private func runTimers(now: UInt64) throws {
        if present, now >= lastValidFrameNs + Self.absentAfterNs {
            // Section 5.2: 30 s without a valid frame. The receive limit falls back to that of the time before HELLO.
            present = false
            enabledBits = 0
            capabilityEventRevision &+= 1
            pendingTimeSync = nil
            resetClipboardSession()
            finishFileTransfer(.interrupted)
            agentMaxPayload = UInt32(AgentProtocol.preHelloMaxPayload)
            parser.receiveLimit = AgentProtocol.preHelloMaxPayload
            counters.agentLost += 1
        }
        if let transfer = fileTransfer, let deadline = transfer.deadlineNs, now >= deadline {
            if transfer.sends < 3 {
                fileTransfer?.sends += 1
                fileTransfer?.deadlineNs = nil
                try sendFileFrame(transfer.frame)
            } else {
                finishFileTransfer(.timedOut)
                if present { try sendFileCancel(id: transfer.id, reason: 2) }
            }
        }
        if let pending = pendingTimeSync, now >= pending.deadlineNs {
            pendingTimeSync = nil
            counters.timeSyncUnanswered += 1
        }
        if let pending = pendingClipboard, now >= pending.deadlineNs {
            pendingClipboard = nil
            counters.clipboardTimeouts += 1
        }
        if present, now >= nextPingNs {
            nextPingNs = now + Self.pingPeriodNs
            let nonce = nextPingNonce
            nextPingNonce &+= 1
            counters.pingsSent += 1
            try send(AgentFrame(type: .ping, seq: takeSeq(), payload: AgentPayload.nonce(nonce)))
        }
        if present, enabledBits & AgentCapability.timeSet != 0, now >= nextTimeSyncNs { try sendTimeSync(reason: 3, now: now) }
        try flushClipboardWrite(now: now)
        if var wait = shutdown {
            if now >= wait.doneDeadlineNs {
                shutdown = nil
                outcomes.append(.timedOut)
            } else if !wait.acked, now >= wait.ackDeadlineNs {
                if !present {
                    // Section 5.1: no frame but ERROR and CAPABILITIES without an accepted HELLO. The request waits for a new
                    // HELLO (which sends it again) or for the deadline of DONE.
                    wait.ackDeadlineNs = now + Self.replyTimeoutNs
                    shutdown = wait
                } else if wait.sends < Self.shutdownSends {
                    wait.sends += 1
                    wait.ackDeadlineNs = now + Self.replyTimeoutNs
                    shutdown = wait
                    try sendShutdownRequest(seq: wait.seq)
                } else {
                    shutdown = nil
                    outcomes.append(.timedOut)
                }
            }
        }
    }

    // MARK: sending

    private func takeSeq() -> UInt32 {
        let seq = nextSeq
        nextSeq = nextSeq == UInt32.max ? 1 : nextSeq + 1
        return seq
    }

    /// Adds the latest host text behind every previously queued frame in the shared agent FIFO.
    private func flushClipboardWrite(now: UInt64) throws {
        guard canClipboard, pendingClipboard == nil, clipboardQueuedSeq == nil, let value = queuedClipboard else { return }
        guard value.text.count <= maxClipboardTextBytes else {
            queuedClipboard = nil
            counters.clipboardAckFailures += 1
            return
        }
        queuedClipboard = nil
        let seq = takeSeq()
        clipboardQueuedSeq = seq
        try send(AgentFrame(type: .clipboardSet, seq: seq, payload: value.encoded()),
                 clipboardValueSent: value, clipboardSequence: seq)
    }

    /// Flushes all frames through one FIFO. Partial COM2 writes retain their frame suffix before any later frame can be emitted.
    private func flushOutbound(now: UInt64) throws {
        while !outboundFrames.isEmpty {
            var frame = outboundFrames[0]
            let remaining = frame.bytes.count - frame.offset
            let count: Int
            do {
                count = try channel.writeToGuest(Array(frame.bytes[frame.offset...]))
            } catch {
                // A channel ABI failure makes this stream unusable. Do not retry an unknown partial write on a later tick.
                outboundFrames.removeAll(keepingCapacity: true)
                outboundBytes = 0
                throw error
            }
            guard count <= remaining else {
                outboundFrames.removeAll(keepingCapacity: true)
                outboundBytes = 0
                throw AgentChannelABIError(function: "od_agent_channel_write_v1 returned an invalid byte count",
                                           status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
            }
            frame.offset += count
            if frame.offset < frame.bytes.count {
                outboundFrames[0] = frame
                if count > 0 { counters.bytesRefusedByChannel += UInt64(frame.bytes.count - frame.offset) }
                return
            }

            outboundFrames.removeFirst()
            outboundBytes -= frame.bytes.count
            if let seq = frame.clipboardSequence, clipboardQueuedSeq == seq {
                clipboardQueuedSeq = nil
            }
            if let value = frame.clipboardValueSent, let seq = frame.clipboardSequence {
                lastHostClipboard = value
                lastGuestClipboard = nil
                pendingClipboard = PendingClipboard(seq: seq, value: value, deadlineNs: now + Self.replyTimeoutNs)
                counters.clipboardSetsSent += 1
            }
            if let seq = frame.fileSequence, fileTransfer?.frame.seq == seq {
                fileTransfer?.deadlineNs = now + Self.replyTimeoutNs
            }
            if let change = frame.clipboardChangeAfterWrite {
                counters.clipboardChangesAccepted += 1
                if clipboardChanges.isEmpty { clipboardChanges.append(change) }
                else { clipboardChanges[clipboardChanges.count - 1] = change }
            }
        }
    }

    /// A new HELLO interrupts the old clipboard session. Started partial frames finish to preserve stream framing, but their
    /// clipboard completion effects are discarded; wholly unsent clipboard frames are removed from the FIFO.
    private func resetClipboardSession() {
        queuedClipboard = nil
        clipboardQueuedSeq = nil
        pendingClipboard = nil
        lastClipboardSetReply = nil
        clipboardChanges.removeAll(keepingCapacity: true)
        lastHostClipboard = nil
        lastGuestClipboard = nil
        var retained: [OutboundFrame] = []
        for var frame in outboundFrames {
            let isClipboardFrame = frame.clipboardSequence != nil || frame.clipboardChangeAfterWrite != nil
            if isClipboardFrame, frame.offset == 0 {
                outboundBytes -= frame.bytes.count
                continue
            }
            if isClipboardFrame {
                frame.clipboardValueSent = nil
                frame.clipboardSequence = nil
                frame.clipboardChangeAfterWrite = nil
            }
            retained.append(frame)
        }
        outboundFrames = retained
    }

    private func removeUnstartedHostClipboardWrites() {
        var retained: [OutboundFrame] = []
        for var frame in outboundFrames {
            guard frame.clipboardSequence != nil else { retained.append(frame); continue }
            if frame.offset == 0 { outboundBytes -= frame.bytes.count }
            else {
                frame.clipboardValueSent = nil
                frame.clipboardSequence = nil
                retained.append(frame)
            }
        }
        outboundFrames = retained
    }

    private func enqueue(_ frame: AgentFrame, clipboardValueSent: ControlV2Clipboard? = nil,
                         clipboardSequence: UInt32? = nil,
                         clipboardChangeAfterWrite: ControlV2Clipboard? = nil) throws {
        let bytes = frame.encoded()
        guard outboundBytes + bytes.count <= Self.outboundQueueLimit else {
            throw AgentChannelABIError(function: "agent outbound frame queue is full",
                                       status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
        }
        outboundFrames.append(OutboundFrame(bytes: bytes, offset: 0, clipboardValueSent: clipboardValueSent,
                                            clipboardSequence: clipboardSequence,
                                            clipboardChangeAfterWrite: clipboardChangeAfterWrite))
        outboundBytes += bytes.count
        counters.framesSent += 1
    }

    /// `TIME_SYNC` is not repeated: a new one replaces a lost one (section 5.3). Without a UTC clock nothing is sent.
    private func sendTimeSync(reason: UInt32, now: UInt64) throws {
        nextTimeSyncNs = now + UInt64(configuration.timeSyncPeriodS) * 1_000_000_000
        guard let utc = timeSource.utcNs else { return }
        if pendingTimeSync != nil { counters.timeSyncUnanswered += 1 }
        let seq = takeSeq()
        pendingTimeSync = PendingTimeSync(seq: seq, deadlineNs: now + Self.replyTimeoutNs)
        counters.timeSyncsSent += 1
        let timeSync = Stage11AgentProbeTimeSync(hostUTCNs: utc, hostMonoNs: timeSource.monotonicNs, reason: reason)
        try send(AgentFrame(type: .timeSync, seq: seq,
                             payload: AgentPayload.timeSync(hostUTCNs: timeSync.hostUTCNs,
                                                            hostMonoNs: timeSync.hostMonoNs,
                                                            reason: timeSync.reason)))
        stage11ProbeTimeSyncSent = timeSync
    }

    private func sendShutdownRequest(seq: UInt32) throws {
        counters.shutdownRequestsSent += 1
        try send(AgentFrame(type: .shutdownRequest, seq: seq,
                             payload: AgentPayload.shutdownRequest(hostTimeoutMs: configuration.shutdownTimeoutMs)))
    }

    private func send(_ frame: AgentFrame, clipboardValueSent: ControlV2Clipboard? = nil,
                      clipboardSequence: UInt32? = nil,
                      clipboardChangeAfterWrite: ControlV2Clipboard? = nil) throws {
        try enqueue(frame, clipboardValueSent: clipboardValueSent, clipboardSequence: clipboardSequence,
                    clipboardChangeAfterWrite: clipboardChangeAfterWrite)
        // Flush through the shared FIFO immediately when possible. A partial frame stays at the head, so this
        // preserves existing send timing without allowing later control or agent frames to split it.
        try flushOutbound(now: timeSource.monotonicNs)
    }

    /// The basename syntax shared by FILE_OFFER and FILE_RESULT in protocol v1 §5.6.
    private static func validFileName(_ name: String) -> Bool {
        guard !name.isEmpty, name != ".", name != "..", name.last != ".", name.last != " " else { return false }
        for scalar in name.unicodeScalars {
            let value = scalar.value
            if value == 0x2F || value == 0x5C || value == 0x3A || value <= 0x1F || value == 0x7F { return false }
        }
        return true
    }

    /// `ERROR` always carries version 1 (section 5.1) and the seq of the rejected frame (section 8).
    private func sendError(_ code: AgentErrorCode, seq: UInt32, offendingType: UInt16, detail: UInt32) throws {
        counters.errorsSent += 1
        try send(AgentFrame(type: .error, seq: seq, payload: AgentPayload.error(code: code, offendingType: offendingType, detail: detail)))
    }

    private func invalid(_ frame: AgentFrame, offset: UInt32) throws {
        try sendError(.invalidPayload, seq: frame.seq, offendingType: frame.type, detail: offset)
    }

    /// The exact length of a fixed payload; otherwise `ERROR invalid_payload` and false.
    private func expectLength(_ frame: AgentFrame, _ length: Int) throws -> Bool {
        guard frame.payload.count == length else {
            try invalid(frame, offset: 0)
            return false
        }
        return true
    }

    private func reservedZero(_ frame: AgentFrame, _ range: Range<Int>) throws -> Bool {
        guard frame.payload[range].allSatisfy({ $0 == 0 }) else {
            try invalid(frame, offset: UInt32(range.lowerBound))
            return false
        }
        return true
    }
}

// MARK: the channel ABI (include/open_desktop/agent_abi_v1.h)

struct AgentChannelABIError: Error, CustomStringConvertible {
    let function: String
    let status: UInt32
    var description: String { "\(function) failed with status \(status)" }
}

/// Startup failures are split by their source. Only an identified OS call failure has an errno for CONTROL_PROTOCOL_V2 `io_error`;
/// ABI statuses remain in the ABI namespace and are fatal host failures.
enum AgentChannelStartupFailure: Error {
    case io(function: String, errno: Int32)
    case abi(function: String, status: UInt32)
    case invalidOutput(function: String, status: UInt32)
}

/// Deterministic fault seam for exercising the real VMHost startup path.
enum AgentChannelStartupFault {
    case io(errno: Int32)
    case abi(status: UInt32)
    case okNull
}

enum AgentChannelABIOperation: Equatable {
    case read
    case write
}

/// TEST-ONLY channel of `--agent-test-inject FD` (S11-22): a detached COM2 device from `od_agent_channel_test_create_v1`.
/// Its guest side is a stream socket of the smoke: bytes read from the socket enter the channel through
/// `od_agent_channel_test_inject_v1`, and what the host wrote is taken by `od_agent_channel_test_drain_v1` (as the guest
/// would read it) and sent to the socket. No session and no guest exist behind it; nothing here is a guest agent.
final class TestAgentChannel: AgentByteChannel {
    /// Bytes drained from the channel and not yet taken by the socket; bounded (more is lost and counted).
    private static let pendingLimit = 262_144

    let fd: Int32
    private var handle: OpaquePointer?
    private var pendingToSocket: [UInt8] = []
    private let testFailureLock = NSLock()
    private var testABIFailure: (operation: AgentChannelABIOperation, status: UInt32)?
    private(set) var guestSideOpen = true
    private(set) var bytesLostToSocket: UInt64 = 0
    /// Socket bytes that did not fit into the TX queue of the channel (the ABI counts them too, as `tx_overflow_bytes`).
    private(set) var bytesLostToChannel: UInt64 = 0

    init(fd: Int32, startupFaultForTesting: AgentChannelStartupFault? = nil) throws {
        self.fd = fd
        do {
            if case .io(let error)? = startupFaultForTesting {
                throw AgentChannelStartupFailure.io(function: "test agent socket preparation", errno: error)
            }
            var one: Int32 = 1
            guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size)) == 0 else {
                throw AgentChannelStartupFailure.io(function: "setsockopt(agent test socket)", errno: errno)
            }
            let flags = fcntl(fd, F_GETFL)
            guard flags >= 0 else {
                throw AgentChannelStartupFailure.io(function: "fcntl(F_GETFL agent test socket)", errno: errno)
            }
            guard fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0 else {
                throw AgentChannelStartupFailure.io(function: "fcntl(F_SETFL agent test socket)", errno: errno)
            }
            guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else {
                throw AgentChannelStartupFailure.io(function: "fcntl(F_SETFD agent test socket)", errno: errno)
            }
            var created: OpaquePointer?
            let status: UInt32
            switch startupFaultForTesting {
            case .abi(let injectedStatus)?: status = injectedStatus
            case .okNull?: status = UInt32(OD_AGENT_STATUS_OK.rawValue)
            case .io, nil: status = od_agent_channel_test_create_v1(&created)
            }
            guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
                throw AgentChannelStartupFailure.abi(function: "od_agent_channel_test_create_v1", status: status)
            }
            guard case .okNull? = startupFaultForTesting else {
                guard let created else {
                    throw AgentChannelStartupFailure.invalidOutput(function: "od_agent_channel_test_create_v1", status: status)
                }
                handle = created
                return
            }
            throw AgentChannelStartupFailure.invalidOutput(function: "od_agent_channel_test_create_v1", status: status)
        } catch {
            // This initializer takes ownership at entry; on failure no object exists to close the descriptor later.
            Darwin.close(fd)
            throw error
        }
    }

    deinit { close() }

    /// Injects one ABI status failure for a VMHost integration test. There is no command-line switch for this seam.
    func injectABIFailureForTesting(_ operation: AgentChannelABIOperation, status: UInt32) {
        testFailureLock.lock()
        testABIFailure = (operation, status)
        testFailureLock.unlock()
    }

    private func takeABIFailureForTesting(_ operation: AgentChannelABIOperation) -> UInt32? {
        testFailureLock.lock()
        defer { testFailureLock.unlock() }
        guard let failure = testABIFailure, failure.operation == operation else { return nil }
        testABIFailure = nil
        return failure.status
    }

    func close() {
        if let handle {
            _ = od_agent_channel_release_v1(handle)
            self.handle = nil
        }
        if guestSideOpen {
            Darwin.close(fd)
            guestSideOpen = false
        }
    }

    func readFromGuest(maxCount: Int) throws -> [UInt8] {
        guard let handle, maxCount > 0 else { return [] }
        if let status = takeABIFailureForTesting(.read) {
            throw AgentChannelABIError(function: "od_agent_channel_read_v1", status: status)
        }
        var buffer = [UInt8](repeating: 0, count: maxCount)
        var count = 0
        let status = buffer.withUnsafeMutableBufferPointer { od_agent_channel_read_v1(handle, $0.baseAddress, $0.count, &count) }
        guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
            throw AgentChannelABIError(function: "od_agent_channel_read_v1", status: status)
        }
        return Array(buffer[..<count])
    }

    func writeToGuest(_ bytes: [UInt8]) throws -> Int {
        guard let handle else { return 0 }
        if let status = takeABIFailureForTesting(.write) {
            throw AgentChannelABIError(function: "od_agent_channel_write_v1", status: status)
        }
        var count = 0
        let status = bytes.withUnsafeBufferPointer { od_agent_channel_write_v1(handle, $0.baseAddress, $0.count, &count) }
        guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
            throw AgentChannelABIError(function: "od_agent_channel_write_v1", status: status)
        }
        return count
    }

    var pollEvents: Int16 {
        guard guestSideOpen else { return 0 }
        return Int16(POLLIN) | (pendingToSocket.isEmpty ? 0 : Int16(POLLOUT))
    }

    /// Moves bytes between the smoke socket and the channel without blocking. A failure of the socket closes the guest side
    /// (the channel stays, the guest is silent); a failure of the ABI is thrown.
    func pumpGuestSide(revents: Int16) throws {
        guard let handle, guestSideOpen else { return }
        if revents & Int16(POLLIN | POLLHUP | POLLERR) != 0 {
            var buffer = [UInt8](repeating: 0, count: 4_096)
            let count = buffer.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
            if count > 0 {
                var injected = 0
                let status = buffer.withUnsafeBufferPointer { od_agent_channel_test_inject_v1(handle, $0.baseAddress, count, &injected) }
                guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
                    throw AgentChannelABIError(function: "od_agent_channel_test_inject_v1", status: status)
                }
                if injected < count { bytesLostToChannel += UInt64(count - injected) }
            } else if count == 0 || (errno != EAGAIN && errno != EWOULDBLOCK && errno != EINTR) {
                return closeGuestSide()
            }
        }
        try drainToSocket()
    }

    /// Takes what the host wrote (as the guest would read it) and sends it to the smoke socket.
    func drainToSocket() throws {
        guard let handle, guestSideOpen else { return }
        var buffer = [UInt8](repeating: 0, count: 4_096)
        while true {
            var count = 0
            let status = buffer.withUnsafeMutableBufferPointer { od_agent_channel_test_drain_v1(handle, $0.baseAddress, $0.count, &count) }
            guard status == UInt32(OD_AGENT_STATUS_OK.rawValue) else {
                throw AgentChannelABIError(function: "od_agent_channel_test_drain_v1", status: status)
            }
            if count == 0 { break }
            let room = Self.pendingLimit - pendingToSocket.count
            pendingToSocket.append(contentsOf: buffer[..<min(count, room)])
            if count > room { bytesLostToSocket += UInt64(count - room) }
        }
        while !pendingToSocket.isEmpty {
            let sent = pendingToSocket.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
            if sent > 0 {
                pendingToSocket.removeFirst(sent)
                continue
            }
            if sent < 0, errno == EINTR { continue }
            if sent < 0, errno == EAGAIN || errno == EWOULDBLOCK { break }
            return closeGuestSide()
        }
    }

    private func closeGuestSide() {
        guard guestSideOpen else { return }
        Darwin.close(fd)
        guestSideOpen = false
        pendingToSocket.removeAll()
    }
}

private extension Array where Element == UInt8 {
    mutating func appendLE<T: FixedWidthInteger>(_ value: T) {
        Swift.withUnsafeBytes(of: value.littleEndian) { append(contentsOf: $0) }
    }
}
