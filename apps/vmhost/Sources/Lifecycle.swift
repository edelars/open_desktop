import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// Lifecycle of one machine over control protocol v2 (protocols/control/CONTROL_PROTOCOL_V2.md, S11-04).
//
// This file is the state machine of section 7: states, the table "state x operation" (7.2), the order of checks, request IDs
// and the replay ring (section 5), ATTACH_RESOURCE checks (section 8). It reads no sockets and runs no profile itself: frames
// come in through `handle`, frames to send and the exit status come out, and the profile session is behind `ProfileRunner`.
// Only test-only profiles exist; profile 32 is gated by the VMHost CLI fixture opt-in and is not a supported guest OS.

/// Exit statuses of the VMHost process in the v2 mode (section 12.3).
enum VMHostExitStatus {
    static let ok: Int32 = 0
    static let usage: Int32 = 2
    static let lockRejected: Int32 = 3
    static let protocolError: Int32 = 4
    static let transportLost: Int32 = 5
    static let failed: Int32 = 6
}

/// A profile that cannot do the requested operation (S4-41b: pause and resume of the Linux direct-boot board, which has no such API).
/// The state machine answers `unsupported` and leaves the state alone; it is not a failure of the session.
struct ProfileUnsupportedError: Error, CustomStringConvertible, Equatable {
    let operation: String
    var description: String { "\(operation) is not supported by this profile" }
}

/// The machine behind the state machine. For test-only profiles this is a display session that is polled; it is not a guest.
/// The `linux-direct` profile (S4-41b, `LinuxDirectProfileRunner`) is a child process of the runner and is not reachable over control v2 yet.
protocol ProfileRunner: AnyObject {
    /// Creates the profile session and everything it needs. A throw means resources are in an unknown state (`failed`).
    func start(profile: UInt32, screens: Int) throws
    /// Stops polling and publishing; the last published frame stays in its slot. Resources are kept.
    /// Throws `ProfileUnsupportedError` when the profile has no pause: nothing changed and the answer is `unsupported`.
    func pause() throws
    /// Starts polling again. The guest clock is corrected by the agent link (TIME_SYNC reason 2, S11-22), not here.
    /// Throws `ProfileUnsupportedError` like `pause`.
    func resume(reason: ControlV2Reason) throws
    /// Destroys the session. A throw means resources are in an unknown state (`failed`).
    func stop() throws
}

/// Profile 8 exposes a session-owned COM2 reference only after its display session has been created.
protocol SessionAgentChannelProvider: AnyObject {
    func makeSessionAgentChannel() throws -> AgentByteChannel
}

/// Fixed profile-32 fixture evidence, read from the still-live engine session.
/// This is deliberately narrower than a guest memory diagnostic interface.
struct Stage11AgentProbeSnapshot {
    /// The engine reached its terminal HLT in this session before the snapshot.
    let engineHalted: Bool
    let evidenceFlags: UInt32
    let capabilitiesSelectedVersion: UInt16
    let capabilitiesReserved: UInt16
    let capabilitiesEnabledBits: UInt32
    let capabilitiesMaxPayload: UInt32
    let capabilitiesTimeSyncPeriodS: UInt32
    let capabilitiesHostSessionID: UInt64
    let timeSyncUTCNs: Int64
    let timeSyncMonoNs: UInt64
    let timeSyncReason: UInt32
    let timeSyncReserved: UInt32
    let timeSyncAckStatus: UInt32
    let timeSyncAckReserved: UInt32
    let timeSyncAckOffsetNs: Int64
    let shutdownTimeoutMs: UInt32

    init(_ raw: od_stage11_agent_probe_snapshot, engineHalted: Bool) {
        self.engineHalted = engineHalted
        evidenceFlags = raw.evidence_flags
        capabilitiesSelectedVersion = raw.capabilities_selected_version
        capabilitiesReserved = raw.capabilities_reserved
        capabilitiesEnabledBits = raw.capabilities_enabled_bits
        capabilitiesMaxPayload = raw.capabilities_max_payload
        capabilitiesTimeSyncPeriodS = raw.capabilities_time_sync_period_s
        capabilitiesHostSessionID = raw.capabilities_host_session_id
        timeSyncUTCNs = raw.time_sync_utc_ns
        timeSyncMonoNs = raw.time_sync_mono_ns
        timeSyncReason = raw.time_sync_reason
        timeSyncReserved = raw.time_sync_reserved
        timeSyncAckStatus = raw.time_sync_ack_status
        timeSyncAckReserved = raw.time_sync_ack_reserved
        timeSyncAckOffsetNs = raw.time_sync_ack_offset_ns
        shutdownTimeoutMs = raw.shutdown_timeout_ms
    }
}

/// Implemented only by the profile runner that owns the CLI-gated probe session.
protocol Stage11AgentProbeSnapshotProvider: AnyObject {
    /// Returns only after boundedly advancing the profile-32 engine to HLT.
    func stage11AgentProbeSnapshot() throws -> Stage11AgentProbeSnapshot
}

/// What the I/O loop does after one request.
struct LifecycleOutput {
    /// Frames in the order they must be sent: events first, the terminal frame last (section 5).
    var frames: [ControlV2Frame] = []
    /// Set when the connection ends after the frames are flushed: the exit status of the process.
    var exitStatus: Int32?
}

private struct CompletedRequest {
    let requestID: UInt32
    let kind: ControlV2Kind
    /// The terminal `ACK` or `ERROR`; nil for `QUERY` (a replay of `QUERY` is a fresh `STATE`).
    let response: ControlV2Response?
}

/// Creation of a RAW image in `<bundle>/disks` over the storage C ABI (STORAGE_HOST_ABI_V1.md, S11-07). The mapping of the ABI
/// statuses to `ERROR` codes of CONTROL_PROTOCOL_V2.md section 12.1 follows the section 9 list of answers; the rows that the
/// protocol does not name are marked "no source" in `apps/vmhost/README.md`.
enum DiskImageStorage {
    struct Outcome {
        var error: ControlV2ValueError?
    }

    static var abiVersionMatches: Bool { od_storage_abi_version() == vmhost_storage_abi_version_v1() }

    /// `status` is an `OD_STORAGE_STATUS_*_V1` value; `osErrno`, `required` and `available` are the fields of `od_storage_error_v1`.
    static func map(status: UInt32, osErrno: Int32, required: UInt64, available: UInt64) -> ControlV2ValueError? {
        switch status {
        case UInt32(OD_STORAGE_STATUS_OK_V1):
            return nil
        case UInt32(OD_STORAGE_STATUS_INVALID_ARGUMENT_V1):
            // The only argument the controller chooses is the capacity (section 9: `aux0` = 8); a bad `dir_fd` is `ioError` here.
            if osErrno != 0 { return ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: osErrno)), detail: "storage: directory descriptor") }
            return ControlV2ValueError(.invalidArgument, aux0: 8, detail: "capacity_bytes")
        case UInt32(OD_STORAGE_STATUS_INVALID_NAME_V1):
            return ControlV2ValueError(.invalidName, aux0: 0, detail: "disk name")
        case UInt32(OD_STORAGE_STATUS_ALREADY_EXISTS_V1):
            return ControlV2ValueError(.diskExists, detail: "an entry with this name exists; it was not touched")
        case UInt32(OD_STORAGE_STATUS_INSUFFICIENT_SPACE_V1):
            return ControlV2ValueError(.insufficientSpace, aux0: required, aux1: available, detail: "not enough free space for the image")
        case UInt32(OD_STORAGE_STATUS_IO_ERROR_V1):
            return ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: osErrno)), detail: "storage I/O error")
        default:
            // Statuses of `inspect` (not_found, not_regular_file, writer_busy, invalid_image, truncated, size_mismatch) and numbers
            // outside the closed list are not answers of `create`: an unexpected ABI result is an I/O error with the number in `detail`.
            // `writer_busy` is not an answer of `create` either (STORAGE_HOST_ABI_V1.md section 7): after an I/O error a file may remain.
            return ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: osErrno)), detail: "storage: unexpected status \(status)")
        }
    }

    /// Opens `<bundle>/disks` (`O_DIRECTORY | O_NOFOLLOW`, VM_BUNDLE 2 item 5) and creates the image by the pair "descriptor + name".
    static func createRaw(bundlePath: String, name: [UInt8], capacityBytes: UInt64) -> Outcome {
        let directory = Darwin.open(bundlePath + "/disks", O_DIRECTORY | O_NOFOLLOW | O_RDONLY | O_CLOEXEC)
        guard directory >= 0 else {
            let code = errno
            return Outcome(error: ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: code)),
                                                      detail: "open disks/ failed, errno \(code)"))
        }
        defer { Darwin.close(directory) }
        var report = od_storage_error_v1(struct_size: UInt32(OD_STORAGE_ERROR_SIZE_V1), os_errno: 0, required_bytes: 0,
                                         available_bytes: 0, reserved: 0)
        let status = name.withUnsafeBufferPointer { buffer in
            od_storage_create_raw_v1(directory, buffer.baseAddress, UInt32(buffer.count), capacityBytes, 0, &report)
        }
        return Outcome(error: map(status: status, osErrno: report.os_errno, required: report.required_bytes,
                                  available: report.available_bytes))
    }
}

/// The worker owns its FD and retains only this mailbox, never the lifecycle or agent.
private final class DropMailbox {
    private let lock = NSLock()
    private var result: (UInt64, UInt32, AgentService.PreparedFileTransfer?)?
    func publish(_ generation: UInt64, _ id: UInt32, _ prepared: AgentService.PreparedFileTransfer?) {
        lock.lock(); defer { lock.unlock() }
        result = (generation, id, prepared)
    }
    func take() -> (UInt64, UInt32, AgentService.PreparedFileTransfer?)? {
        lock.lock(); defer { lock.unlock() }
        let value = result
        result = nil
        return value
    }
}

final class Lifecycle {
    private struct DropEntry { let descriptor: Int32; let requestID: UInt32 }
    private var drops: [DropEntry] = []
    private var dropEpoch: (ObjectIdentifier, UInt64)?
    private var dropGeneration: UInt64 = 0
    private let dropMailbox = DropMailbox()
    private let prepareDrop: (Int32, UInt64) throws -> AgentService.PreparedFileTransfer
    private var dropWorkerActive = false
    private var preparedDrop: (UInt32, AgentService.PreparedFileTransfer)?
    private var workerDropID: UInt32?
    private var activeDropID: UInt32?
    private struct DropRecord {
        let opted: Bool
        var pending: ControlV2FileTransferStatus?
        var last: ControlV2FileTransferStatus?
        var preparedTotal: UInt64?
    }
    private var dropRecords: [UInt32: DropRecord] = [:]
    private var dropOrder: [UInt32] = []
    var hasDropWorker: Bool { dropWorkerActive }

    let runner: ProfileRunner
    /// The guest agent (S11-22); nil when the process has no agent channel. Without it `SHUTDOWN` is `unsupported_no_agent`.
    private var agent: GuestAgentLink?
    private let hasDetachedAgentInjection: Bool
    private let allowStage11AgentProbe: Bool
    private var stage11AgentProbeReadinessLogged = false
    private let agentConfiguration: AgentService.Configuration
    private let enableFileDrop: Bool
    private let lockFailure: BundleLockFailure?
    let hostMemoryBytes: UInt64
    /// `--bundle` of the process. `PREPARE_DISK` opens `<bundle>/disks` itself (section 9); nil only in unit tests.
    let bundlePath: String?
    /// How long `START` of profile 128 looks at the new child for an early exit (a refusal of its arguments or its state).
    var earlyExitWindowNs: UInt64 = 300_000_000
    /// The child-process side of profile 128 (WindowsMachineRunner); nil without an `od-runner` helper: `CONFIGURE` of profile 128 is `unsupported`.
    let windows: WindowsInstallControlling?
    let natMAC: String?
    /// The repeat of `PROGRESS` of a long `PREPARE_INSTALL` (INSTALL_MESSAGES.md 2, "Живость": at least every 10 s).
    let installProgressRepeatNs: UInt64
    /// The clock of the timers of this file; the tests replace it.
    let clock: () -> UInt64
    var prepareFlight: PrepareFlight?
    var installRun: InstallRun?
    /// The last installation state that this process knows (the snapshot after `CONFIGURE`, the end of a `PREPARE_INSTALL`, `FINISH_INSTALL`).
    var knownInstall: WindowsInstallStatus?
    /// Events of the child that were read while `START` waited for an early exit and are not sent yet.
    var pendingRunEvents: [WindowsHelperEvent] = []

    private(set) var state: ControlV2State = .stopped
    private(set) var configuration: ControlV2Configure?
    private(set) var lastReason: UInt32 = 0
    private(set) var helloSeen = false
    /// `H` of section 5: the largest accepted request ID.
    private(set) var highestRequestID: UInt32 = 0
    private var ring: [CompletedRequest] = []
    /// The request in flight (section 5): accepted, without its terminal answer yet. Only `SHUTDOWN` is ever in flight.
    var inFlight: (requestID: UInt32, kind: ControlV2Kind)?
    /// Descriptors stored by `ATTACH_RESOURCE`: nothing is done with them before S11-08 and later tasks (section 8 item 4).
    private(set) var attached: [UInt16: [UInt16: Int32]] = [:]

    init(runner: ProfileRunner, lockFailure: BundleLockFailure?, hostMemoryBytes: UInt64, bundlePath: String? = nil,
         agent: GuestAgentLink? = nil, hasDetachedAgentInjection: Bool = false, allowStage11AgentProbe: Bool = false,
         agentConfiguration: AgentService.Configuration = AgentService.Configuration(), enableFileDrop: Bool = false,
         prepareDrop: @escaping (Int32, UInt64) throws -> AgentService.PreparedFileTransfer = FileDropSource.prepare,
         windows: WindowsInstallControlling? = nil, natMAC: String? = nil, installProgressRepeatNs: UInt64 = 2_000_000_000,
         clock: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds }) {
        self.windows = windows
        self.natMAC = natMAC
        self.installProgressRepeatNs = installProgressRepeatNs
        self.clock = clock
        self.runner = runner
        self.agent = agent
        self.hasDetachedAgentInjection = hasDetachedAgentInjection
        self.allowStage11AgentProbe = allowStage11AgentProbe
        self.agentConfiguration = agentConfiguration
        self.enableFileDrop = enableFileDrop
        self.prepareDrop = prepareDrop
        self.lockFailure = lockFailure
        self.hostMemoryBytes = hostMemoryBytes
        self.bundlePath = bundlePath
    }

    /// Worker ownership is counted until its completion is observed, conservatively including a closed FD awaiting collection.
    var attachedDescriptorCount: Int {
        attached.values.reduce(0) { $0 + $1.count } + drops.count + (dropWorkerActive ? 1 : 0)
    }
    var hasLockFailure: Bool { lockFailure != nil }
    var activeAgentService: AgentService? { agent as? AgentService }

    /// Validate the first frame before startup resources are created. The normal `handle` path repeats this validation while
    /// applying the handshake state change, so no malformed HELLO can cause side effects.
    func validateInitialHello(_ received: ControlV2Received) throws {
        let request: ControlV2Request
        do {
            request = try ControlV2Request.parse(received.frame)
        } catch {
            closeDescriptor(received.descriptor)
            throw error
        }
        guard case .hello = request else {
            closeDescriptor(received.descriptor)
            throw ControlV2FatalError.helloExpected
        }
        guard received.frame.requestID == 0 else {
            closeDescriptor(received.descriptor)
            throw ControlV2FatalError.structure("HELLO has request id \(received.frame.requestID)")
        }
    }

    func installAgent(_ agent: GuestAgentLink) { self.agent = agent }

    func stage11AgentProbeReadinessIfNeeded() {
        guard allowStage11AgentProbe, !stage11AgentProbeReadinessLogged,
              let service = agent as? AgentService,
              service.counters.hellosAccepted == 1, service.counters.timeSyncAcks == 1 else { return }
        stage11AgentProbeReadinessLogged = true
        fputs("S11_23_AGENT_READY host_session_id=\(service.hostSessionID) hello=1 time_sync_ack=1 status=\(service.counters.lastTimeSyncStatus ?? UInt32.max) offset_ns=\(service.counters.lastTimeSyncOffsetNs)\n", stderr)
    }

    private func verifyStage11AgentProbeSnapshot(_ service: AgentService) throws -> Stage11AgentProbeSnapshot {
        guard allowStage11AgentProbe, let provider = runner as? Stage11AgentProbeSnapshotProvider,
              service.counters.hellosAccepted == 1, service.counters.timeSyncsSent == 1,
              service.counters.timeSyncAcks == 1, service.counters.shutdownAcksAccepted == 1,
              service.counters.shutdownDoneAccepted == 1,
              let capabilities = service.stage11ProbeCapabilitiesSent,
              let timeSync = service.stage11ProbeTimeSyncSent else {
            throw FrameTransportError.hostRefusal("S11-23 probe snapshot preconditions are not satisfied")
        }
        let snapshot = try provider.stage11AgentProbeSnapshot()
        // The real process sends only the one valid CAPS frame, unlike the
        // Rust fixture test which first injects bad-CRC and invalid CAPS.
        guard snapshot.engineHalted,
              snapshot.evidenceFlags == 4,
              snapshot.capabilitiesSelectedVersion == capabilities.selectedVersion,
              snapshot.capabilitiesReserved == 0,
              snapshot.capabilitiesEnabledBits == capabilities.enabledBits,
              snapshot.capabilitiesMaxPayload == capabilities.maxPayload,
              snapshot.capabilitiesTimeSyncPeriodS == capabilities.timeSyncPeriodS,
              snapshot.capabilitiesHostSessionID == capabilities.hostSessionID,
              snapshot.timeSyncUTCNs == timeSync.hostUTCNs,
              snapshot.timeSyncMonoNs == timeSync.hostMonoNs,
              snapshot.timeSyncReason == timeSync.reason,
              snapshot.timeSyncReserved == 0,
              snapshot.timeSyncAckStatus == service.counters.lastTimeSyncStatus,
              snapshot.timeSyncAckReserved == 0,
              snapshot.timeSyncAckOffsetNs == service.counters.lastTimeSyncOffsetNs,
              snapshot.shutdownTimeoutMs == service.stage11ProbeShutdownTimeoutMs else {
            throw FrameTransportError.hostRefusal("S11-23 probe RAM snapshot differs from this AgentService session (flags=\(snapshot.evidenceFlags), caps_session=\(snapshot.capabilitiesHostSessionID), time_reason=\(snapshot.timeSyncReason), ack_status=\(snapshot.timeSyncAckStatus), ack_offset=\(snapshot.timeSyncAckOffsetNs))")
        }
        return snapshot
    }

    private func logStage11AgentProbeSnapshot(_ snapshot: Stage11AgentProbeSnapshot) {
        fputs("S11_23_AGENT_RAM_SNAPSHOT engine_halted=\(snapshot.engineHalted ? 1 : 0) flags=\(snapshot.evidenceFlags) host_session_id=\(snapshot.capabilitiesHostSessionID) caps_enabled=\(snapshot.capabilitiesEnabledBits) caps_max_payload=\(snapshot.capabilitiesMaxPayload) caps_period_s=\(snapshot.capabilitiesTimeSyncPeriodS) time_utc_ns=\(snapshot.timeSyncUTCNs) time_mono_ns=\(snapshot.timeSyncMonoNs) time_reason=\(snapshot.timeSyncReason) time_status=\(snapshot.timeSyncAckStatus) time_offset_ns=\(snapshot.timeSyncAckOffsetNs) shutdown_timeout_ms=\(snapshot.shutdownTimeoutMs)\n", stderr)
    }

    /// Called by the connection teardown before the session owner is destroyed.
    func closeAgent() throws {
        invalidateDrops()
        let current = agent
        agent = nil
        if let service = current as? AgentService { try service.close() }
    }

    /// A proven operating-system resource preparation failure before READY. The state remains stopped and no state event is sent.
    func startupIOFailure(function: String, errno: Int32) -> LifecycleOutput {
        let report = ControlV2ErrorReport(code: .ioError, failedKind: 0, flags: ControlV2ErrorReport.flagFatal,
                                          state: state.rawValue, aux0: UInt64(UInt32(bitPattern: errno)),
                                          detail: "\(function) failed during startup, errno \(errno)")
        return LifecycleOutput(frames: [ControlV2Frame(response: .error(report), requestID: 0)],
                               exitStatus: VMHostExitStatus.lockRejected)
    }

    /// Exit status when the peer closes the connection between frames (section 11): `stopped` is a normal end, the others are a lost transport.
    /// With a failed `lock` an EOF before `HELLO` is status 4, as garbage instead of `HELLO` is (section 4 item 2): the controller
    /// gets no `READY` and no reason. With the lock held an EOF before `HELLO` is an EOF in `stopped` without a request in flight
    /// (status 0): the section 12.3 table does not name this case separately.
    func statusOnEndOfStream() -> Int32 {
        if lockFailure != nil, !helloSeen { return VMHostExitStatus.protocolError }
        // CONTROL_PROTOCOL_V2 12.3: an EOF between frames in `stopped` is 0; the transport lost with a request in flight (a PREPARE_INSTALL of
        // profile 128 runs in `stopped`) is 5, in any state.
        return state == .stopped && inFlight == nil ? VMHostExitStatus.ok : VMHostExitStatus.transportLost
    }

    /// Closes descriptors stored by `ATTACH_RESOURCE`.
    func closeAttachedDescriptors() {
        invalidateDrops()
        for (_, byIndex) in attached { for (_, descriptor) in byIndex { Darwin.close(descriptor) } }
        attached.removeAll()
    }

    func stateReport() -> ControlV2StateReport {
        var flags: UInt32 = 0
        if let configuration {
            flags |= ControlV2StateReport.flagConfigured
            if configuration.hasDisks { flags |= ControlV2StateReport.flagDisksNonEmpty }
        }
        return ControlV2StateReport(state: state.rawValue, flags: flags, lastReason: lastReason)
    }

    // MARK: entry

    /// One frame of the controlling process. Throws `ControlV2FatalError`: the connection is closed without a reply (status 4).
    /// A descriptor that arrives with the frame is stored or closed here.
    func handle(_ received: ControlV2Received) throws -> LifecycleOutput {
        let frame = received.frame
        let request: ControlV2Request
        do {
            request = try ControlV2Request.parse(frame)
        } catch {
            closeDescriptor(received.descriptor)
            throw error
        }
        guard helloSeen else {
            closeDescriptor(received.descriptor)
            guard case .hello = request else { throw ControlV2FatalError.helloExpected }
            guard frame.requestID == 0 else { throw ControlV2FatalError.structure("HELLO has request id \(frame.requestID)") }
            helloSeen = true
            return answerHello()
        }
        if case .hello = request {
            closeDescriptor(received.descriptor)
            throw ControlV2FatalError.helloRepeated
        }
        let requestID = frame.requestID
        guard requestID != 0 else {
            closeDescriptor(received.descriptor)
            throw ControlV2FatalError.requestIDZero
        }
        if requestID > highestRequestID, requestID != highestRequestID + 1 {
            closeDescriptor(received.descriptor)
            throw ControlV2FatalError.requestIDSkipped
        }
        if requestID <= highestRequestID {
            closeDescriptor(received.descriptor)
            return replay(requestID: requestID, kind: frame.kind)
        }
        highestRequestID = requestID
        // Step 3: a request in flight (only `SHUTDOWN`, waiting for the agent). `QUERY` is answered, `STOP` interrupts the
        // shutdown (section 7.2 note 4), everything else is `operation_in_progress`.
        // Only a SHUTDOWN in flight is interrupted by STOP; a PREPARE_INSTALL in flight is not (INSTALL_MESSAGES.md 2: its cancel is the
        // teardown of the client).
        if let flight = inFlight, frame.kind != .query, !(frame.kind == .stop && flight.kind != .prepareInstall) {
            closeDescriptor(received.descriptor)
            let report = errorReport(.operationInProgress, kind: frame.kind)
            remember(requestID: requestID, kind: frame.kind, response: .error(report))
            return LifecycleOutput(frames: [ControlV2Frame(response: .error(report), requestID: requestID)])
        }
        let output = dispatch(request, requestID: requestID, descriptor: received.descriptor)
        if let terminal = output.terminal {
            remember(requestID: requestID, kind: frame.kind, response: terminal)
        } else if frame.kind == .query {
            remember(requestID: requestID, kind: frame.kind, response: nil)
        }
        return output.result
    }

    // MARK: handshake (section 4)

    private func answerHello() -> LifecycleOutput {
        if let lockFailure {
            // Instead of READY: failed_kind 0 (not caused by a request), fatal, the code of the lock outcome (section 4 item 2).
            let error = ControlV2ErrorReport(
                code: lockFailure.errorCode, failedKind: 0, flags: ControlV2ErrorReport.flagFatal, state: state.rawValue,
                aux0: UInt64(UInt32(bitPattern: lockFailure.errnoValue)), detail: "bundle lock: \(lockFailure)")
            return LifecycleOutput(frames: [ControlV2Frame(response: .error(error), requestID: 0)],
                                   exitStatus: VMHostExitStatus.lockRejected)
        }
        return LifecycleOutput(frames: [ControlV2Frame(response: .ready(profile: ControlV2.readyProfile), requestID: 0)])
    }

    // MARK: request IDs (section 5)

    func remember(requestID: UInt32, kind: ControlV2Kind, response: ControlV2Response?) {
        ring.append(CompletedRequest(requestID: requestID, kind: kind, response: response))
        if ring.count > ControlV2.requestRingSize { ring.removeFirst(ring.count - ControlV2.requestRingSize) }
    }

    /// ID not above `H`: a status request, never a second execution. The state does not change and `H` does not move.
    private func replay(requestID: UInt32, kind: ControlV2Kind) -> LifecycleOutput {
        if let inFlight, inFlight.requestID == requestID {
            guard inFlight.kind == kind else {
                return LifecycleOutput(frames: [errorFrame(.requestIDConflict, kind: kind, requestID: requestID)])
            }
            // Not terminal: the answer of the request in flight comes later with the same ID (section 6.2).
            let ack = ControlV2Ack(code: ControlV2Ack.codeInProgress, ackedKind: kind.rawValue, state: state.rawValue)
            return LifecycleOutput(frames: [ControlV2Frame(response: .ack(ack), requestID: requestID)])
        }
        guard let entry = ring.first(where: { $0.requestID == requestID }) else {
            return LifecycleOutput(frames: [errorFrame(.requestIDStale, kind: kind, requestID: requestID)])
        }
        guard entry.kind == kind else {
            return LifecycleOutput(frames: [errorFrame(.requestIDConflict, kind: kind, requestID: requestID)])
        }
        switch entry.response {
        case .ack(var ack)?:
            ack.flags |= ControlV2Ack.flagReplayed
            return LifecycleOutput(frames: [ControlV2Frame(response: .ack(ack), requestID: requestID)])
        case .error(var error)?:
            error.flags |= ControlV2ErrorReport.flagReplayed
            return LifecycleOutput(frames: [ControlV2Frame(response: .error(error), requestID: requestID)])
        default:
            return LifecycleOutput(frames: [ControlV2Frame(response: .state(stateReport()), requestID: requestID)])
        }
    }

    // MARK: dispatch (section 7.2, order of checks)

    struct Dispatched {
        var result = LifecycleOutput()
        /// The ACK or ERROR to keep in the ring.
        var terminal: ControlV2Response?
    }

    private func dispatch(_ request: ControlV2Request, requestID: UInt32, descriptor: Int32?) -> Dispatched {
        let kind = request.kind
        func fail(_ error: ControlV2ValueError) -> Dispatched {
            closeDescriptor(descriptor)
            return reject(error, kind: kind, requestID: requestID)
        }
        // Step 4: SUSPEND/SAVE/CHECKPOINT/RESTORE answer `unsupported` in every state.
        switch request {
        case .reservedStage9:
            return fail(ControlV2ValueError(.unsupported, detail: "suspend, save, checkpoint and restore belong to stage 9"))
        default: break
        }
        // Step 5: a non-zero operation ID cannot be recorded: no durable operation record exists (VM_STATE 3.2; the narrowed S9-06 gave none).
        switch request {
        case .start(let operationID), .stop(let operationID), .shutdown(let operationID):
            if operationID != 0 {
                return fail(ControlV2ValueError(.unsupportedDurability, detail: "no durable operation record"))
            }
        default: break
        }
        // Steps 6 and 7: admissibility in the state, then the checks of the operation.
        switch request {
        case .hello, .reservedStage9:
            return fail(ControlV2ValueError(.invalidState)) // unreachable: handled above
        case .setClipboard(let clipboard):
            if state == .shuttingDown { return fail(ControlV2ValueError(.operationInProgress)) }
            guard state == .running else { return fail(ControlV2ValueError(.invalidState)) }
            if let violation = clipboard.validate() { return fail(violation) }
            guard configuration?.clipboardSync == 1 else {
                return fail(ControlV2ValueError(.unsupported, aux0: 14, detail: "clipboard_sync is disabled"))
            }
            guard let service = agent as? AgentService, service.canClipboard else {
                return fail(ControlV2ValueError(.unsupportedNoAgent, detail: "no live CLIPBOARD-enabled agent"))
            }
            guard clipboard.text.count <= service.maxClipboardTextBytes else {
                return fail(ControlV2ValueError(.unsupported, detail: "agent max_payload cannot carry this clipboard value"))
            }
            guard service.enqueueClipboard(clipboard) else {
                return fail(ControlV2ValueError(.busy, detail: "clipboard queue is full"))
            }
            return accept(.setClipboard, requestID: requestID)
        case .query:
            var dispatched = Dispatched()
            dispatched.result.frames = [ControlV2Frame(response: .state(stateReport()), requestID: requestID)]
            return dispatched
        case .configure(let value):
            return configure(value, requestID: requestID)
        case .attachResource(let attach):
            return attachResource(attach, descriptor: descriptor, requestID: requestID)
        case .cancelFileTransfer(let id):
            guard state == .running || state == .paused else { return fail(ControlV2ValueError(.invalidState)) }
            captureDropOutcome()
            guard let record = dropRecords[id], record.opted else { return fail(ControlV2ValueError(.invalidArgument)) }
            if record.last?.isTerminal != true {
                if let index = drops.firstIndex(where: { $0.requestID == id }) {
                    Darwin.close(drops.remove(at: index).descriptor)
                }
                if preparedDrop?.0 == id { preparedDrop = nil }
                if activeDropID == id {
                    activeAgentService?.cancelFileTransferDeferred()
                    captureDropOutcome()
                }
                if dropRecords[id]?.last?.isTerminal != true { finishDrop(id, status: 20) }
            }
            return accept(.cancelFileTransfer, requestID: requestID)
        case .prepareDisk(let prepare):
            return prepareDisk(prepare, requestID: requestID)
        case .prepareInstall(let prepare):
            closeDescriptor(descriptor)
            return prepareInstall(prepare, requestID: requestID)
        case .finishInstall:
            closeDescriptor(descriptor)
            return finishInstall(requestID: requestID)
        case .start:
            return start(requestID: requestID)
        case .pause(let reason):
            return pause(reason: reason, requestID: requestID)
        case .resume(let reason):
            return resume(reason: reason, requestID: requestID)
        case .stop:
            return stop(requestID: requestID)
        case .shutdown:
            return shutdown(requestID: requestID)
        }
    }

    private func configure(_ value: ControlV2Configure, requestID: UInt32) -> Dispatched {
        guard state == .stopped, configuration == nil else {
            return reject(ControlV2ValueError(.invalidState), kind: .configure, requestID: requestID)
        }
        if value.machineProfile == ControlV2Configure.windowsX64Profile, windows == nil {
            // E11 of ADR-0034: a VMHost without the helper does not offer the profile.
            return reject(ControlV2ValueError(.unsupported, aux0: 0, detail: "profile 128 needs the od-runner helper"),
                          kind: .configure, requestID: requestID)
        }
        if let violation = value.validate(allowStage11AgentProbe: allowStage11AgentProbe, allowWindowsX64: windows != nil) {
            return reject(violation, kind: .configure, requestID: requestID)
        }
        // INSTALL_MESSAGES.md 3: one snapshot after the ACK of CONFIGURE of profile 128, request ID 0. The state is read first: when `status` does
        // not answer, the client would wait for a snapshot that never comes, so the CONFIGURE is refused with `io_error` (it can be repeated).
        var snapshot: [ControlV2Frame] = []
        if value.machineProfile == ControlV2Configure.windowsX64Profile {
            do { snapshot = try installSnapshotFrames() } catch {
                return reject(ControlV2ValueError(.ioError, aux0: 0, detail: "the installation state cannot be read: \(error)"),
                              kind: .configure, requestID: requestID)
            }
        }
        configuration = value
        (agent as? AgentService)?.configureClipboardSync(value.clipboardSync == 1)
        var accepted = accept(.configure, requestID: requestID)
        accepted.result.frames += snapshot
        return accepted
    }

    /// Section 9: state (step 6), then format, capacity and name, then the image through `od_storage_create_raw_v1` (S11-07). The call is
    /// synchronous and has no progress callback, so the only `PROGRESS` is the final one (`completed == total`) before the `ACK`.
    private func prepareDisk(_ value: ControlV2PrepareDisk, requestID: UInt32) -> Dispatched {
        guard state == .stopped else { return reject(ControlV2ValueError(.invalidState), kind: .prepareDisk, requestID: requestID) }
        if let violation = value.validate() { return reject(violation, kind: .prepareDisk, requestID: requestID) }
        guard let bundlePath else {
            return reject(ControlV2ValueError(.unsupported, detail: "no bundle path: PREPARE_DISK has nowhere to create the image"),
                          kind: .prepareDisk, requestID: requestID)
        }
        guard DiskImageStorage.abiVersionMatches else {
            return failure(kind: .prepareDisk, requestID: requestID, detail: "storage ABI version of libod_host.a does not match the header")
        }
        let outcome = DiskImageStorage.createRaw(bundlePath: bundlePath, name: value.name, capacityBytes: value.capacityBytes)
        if let error = outcome.error { return reject(error, kind: .prepareDisk, requestID: requestID) }
        let progress = ControlV2Frame(response: .progress(requestKind: UInt32(ControlV2Kind.prepareDisk.rawValue),
                                                         completed: value.capacityBytes, total: value.capacityBytes),
                                      requestID: requestID)
        return accept(.prepareDisk, requestID: requestID, after: [progress])
    }

    /// Section 7.3 in the order of VM_BUNDLE 3.5 items 2, 3, 4 and 7.
    private func startChecks(_ configuration: ControlV2Configure) -> ControlV2ValueError? {
        if configuration.machineProfile == ControlV2Configure.windowsX64Profile { return windowsStartChecks(configuration) }
        if configuration.hasDisks {
            return ControlV2ValueError(.unsupportedDurability, detail: "a machine with a disk (VM_BUNDLE 3.4 item 4)")
        }
        if (configuration.machineProfile == 8 || configuration.machineProfile == ControlV2Configure.stage11AgentProbeTestProfile), hasDetachedAgentInjection {
            return ControlV2ValueError(.unsupported, aux0: UInt64(configuration.machineProfile),
                                       detail: "the selected profile owns its COM2 channel through the display session; detached test injection cannot be combined")
        }
        let clipboardAvailable = configuration.clipboardSync == 0 ||
            (hasDetachedAgentInjection && (configuration.machineProfile == 1 || configuration.machineProfile == 4))
        let unsupported: [(Bool, UInt64, String)] = [
            (configuration.network != 0, 12, "network"), (configuration.audio != 0, 13, "audio"),
            (!clipboardAvailable, 14, "clipboard_sync"), (configuration.bootMedia != 0, 15, "boot_media"),
            (!configuration.sharedFolders.isEmpty, 17, "shared folders"),
        ]
        if let first = unsupported.first(where: { $0.0 }) {
            return ControlV2ValueError(.unsupported, aux0: first.1, detail: "\(first.2) is not available on a test-only profile")
        }
        let limitMiB = hostMemoryBytes / 2 / (1024 * 1024)
        if UInt64(configuration.memoryMiB) > limitMiB {
            return ControlV2ValueError(.hostMemoryExceeded, aux0: UInt64(configuration.memoryMiB), aux1: limitMiB,
                                       detail: "memory_mib is above half of the host memory")
        }
        // Item 4 of section 7.3 (the image is missing) is unreachable while the disk check above answers first.
        return nil
    }

    private func start(requestID: UInt32) -> Dispatched {
        guard state == .stopped else { return reject(ControlV2ValueError(.invalidState), kind: .start, requestID: requestID) }
        guard let configuration else { return reject(ControlV2ValueError(.notConfigured), kind: .start, requestID: requestID) }
        if let violation = startChecks(configuration) { return reject(violation, kind: .start, requestID: requestID) }
        if configuration.machineProfile == ControlV2Configure.windowsX64Profile {
            return windowsStart(configuration, requestID: requestID)
        }
        do {
            try runner.start(profile: configuration.machineProfile, screens: Int(configuration.displayScreens))
            if configuration.machineProfile == 8 || configuration.machineProfile == ControlV2Configure.stage11AgentProbeTestProfile {
                guard let provider = runner as? SessionAgentChannelProvider else {
                    throw AgentChannelABIError(function: "session-owned COM2 provider is unavailable", status: UInt32(OD_AGENT_STATUS_INTERNAL_ERROR.rawValue))
                }
                let channel = try provider.makeSessionAgentChannel()
                var configuration = agentConfiguration
                if enableFileDrop && self.configuration?.machineProfile == 8 {
                    configuration.allowedBits |= AgentCapability.fileDrop
                }
                let service = AgentService(channel: channel, configuration: configuration)
                agent = service
            }
        } catch {
            // A failed session-channel acquisition is fatal, but release any acquired service reference and destroy the session
            // before returning the START failure. The normal process teardown repeats these operations idempotently.
            try? closeAgent()
            try? runner.stop()
            return failure(kind: .start, requestID: requestID, detail: "profile session could not be created: \(error)")
        }
        agent?.machineStarted()
        return accept(.start, requestID: requestID, after: transition(to: .running, reason: .user, requestID: requestID))
    }

    private func pause(reason: UInt32, requestID: UInt32) -> Dispatched {
        guard state == .running else { return reject(ControlV2ValueError(.invalidState), kind: .pause, requestID: requestID) }
        guard let pauseReason = ControlV2Reason(rawValue: reason),
              [.user, .systemSleep, .diskSpace].contains(pauseReason) else {
            return reject(ControlV2ValueError(.invalidArgument, aux0: 0, detail: "PAUSE reason"), kind: .pause, requestID: requestID)
        }
        // The safe point is immediate: polling is only a flag of the I/O loop, so `pause_timeout` cannot occur here.
        do {
            try runner.pause()
        } catch let error as ProfileUnsupportedError {
            return reject(ControlV2ValueError(.unsupported, detail: "\(error)"), kind: .pause, requestID: requestID)
        } catch {
            return failure(kind: .pause, requestID: requestID, detail: "profile session could not be paused: \(error)")
        }
        agent?.machinePaused()
        return accept(.pause, requestID: requestID, after: transition(to: .paused, reason: pauseReason, requestID: requestID))
    }

    private func resume(reason: UInt32, requestID: UInt32) -> Dispatched {
        guard state == .paused else { return reject(ControlV2ValueError(.invalidState), kind: .resume, requestID: requestID) }
        guard let resumeReason = ControlV2Reason(rawValue: reason), [.user, .systemWake].contains(resumeReason) else {
            return reject(ControlV2ValueError(.invalidArgument, aux0: 0, detail: "RESUME reason"), kind: .resume, requestID: requestID)
        }
        do {
            try runner.resume(reason: resumeReason)
        } catch let error as ProfileUnsupportedError {
            return reject(ControlV2ValueError(.unsupported, detail: "\(error)"), kind: .resume, requestID: requestID)
        } catch {
            return failure(kind: .resume, requestID: requestID, detail: "profile session could not be resumed: \(error)")
        }
        agent?.machineResumed()
        return accept(.resume, requestID: requestID, after: transition(to: .running, reason: resumeReason, requestID: requestID))
    }

    private func stop(requestID: UInt32) -> Dispatched {
        switch state {
        case .stopped:
            if let configuration, configuration.hasDisks, configuration.machineProfile != ControlV2Configure.windowsX64Profile {
                return reject(ControlV2ValueError(.unsupportedDurability, detail: "STOP of a machine with a disk (VM_BUNDLE 3.4 item 4)"),
                              kind: .stop, requestID: requestID)
            }
            // `stopped` to `stopped` is not a transition: ACK without STATE_CHANGED, then the connection ends (section 6.4).
            var dispatched = accept(.stop, requestID: requestID)
            dispatched.result.exitStatus = VMHostExitStatus.ok
            return dispatched
        case .running where configuration?.machineProfile == ControlV2Configure.windowsX64Profile:
            return windowsStop(requestID: requestID)
        case .running, .paused, .shuttingDown:
            if state == .shuttingDown {
                // The SHUTDOWN in flight ends without a terminal answer (section 5, section 7.2 note 4).
                agent?.cancelShutdown()
                inFlight = nil
            }
            do { try closeAgent() } catch {
                try? runner.stop()
                return failure(kind: .stop, requestID: requestID, detail: "agent channel could not be released: \(error)")
            }
            do {
                try runner.stop()
            } catch {
                return failure(kind: .stop, requestID: requestID, detail: "profile session could not be destroyed: \(error)")
            }
            var dispatched = accept(.stop, requestID: requestID, after: transition(to: .stopped, reason: .user, requestID: requestID))
            dispatched.result.exitStatus = VMHostExitStatus.ok
            return dispatched
        case .failed:
            return reject(ControlV2ValueError(.invalidState), kind: .stop, requestID: requestID)
        }
    }

    /// Section 7.2 step 7. S9-06 is closed (2026-11-18, narrowed v1): durability is refused by `disk_count > 0` while VM_BUNDLE
    /// 3.4 item 4 holds, then the agent decides: none (or without the `SHUTDOWN` capability) is `unsupported_no_agent`; with one
    /// the request goes in flight, `STATE_CHANGED → shutting_down` is sent and the answer comes with `agentShutdownFinished`.
    private func shutdown(requestID: UInt32) -> Dispatched {
        guard state == .running else { return reject(ControlV2ValueError(.invalidState), kind: .shutdown, requestID: requestID) }
        if configuration?.hasDisks == true, configuration?.machineProfile != ControlV2Configure.windowsX64Profile {
            return reject(ControlV2ValueError(.unsupportedDurability, detail: "guest shutdown of a machine with a disk (VM_BUNDLE 3.4 item 4)"),
                          kind: .shutdown, requestID: requestID)
        }
        guard let agent, agent.canShutdown else {
            return reject(ControlV2ValueError(.unsupportedNoAgent, detail: "no guest agent with the SHUTDOWN capability"),
                          kind: .shutdown, requestID: requestID)
        }
        agent.beginShutdown()
        inFlight = (requestID, .shutdown)
        var dispatched = Dispatched()
        dispatched.result.frames = transition(to: .shuttingDown, reason: .user, requestID: requestID)
        return dispatched
    }

    /// The end of a guest shutdown in flight (S11-22 step 3). `done` on a profile without a persistent root (test-only): the
    /// session is destroyed, `STATE_CHANGED → stopped` (`guest_shutdown`), `ACK`, then the connection ends (status 0). A timeout or
    /// a refusal of the agent returns to `running` with `STATE_CHANGED → running` (`guest_shutdown`) and a non-fatal `ERROR`;
    /// the VMHost does not stop.
    func agentShutdownFinished(_ outcome: AgentShutdownOutcome) -> LifecycleOutput {
        guard let flight = inFlight, flight.kind == .shutdown, state == .shuttingDown else { return LifecycleOutput() }
        inFlight = nil
        let requestID = flight.requestID
        let dispatched: Dispatched
        switch outcome {
        case .done:
            let probeService = agent as? AgentService
            if allowStage11AgentProbe {
                guard let probeService else {
                    try? runner.stop()
                    return failure(kind: .shutdown, requestID: requestID, detail: "S11-23 probe AgentService disappeared before RAM snapshot").result
                }
                do {
                    let snapshot = try verifyStage11AgentProbeSnapshot(probeService)
                    logStage11AgentProbeSnapshot(snapshot)
                } catch {
                    fputs("S11_23_AGENT_RAM_SNAPSHOT_FAILED \(error)\n", stderr)
                    try? closeAgent()
                    try? runner.stop()
                    return failure(kind: .shutdown, requestID: requestID, detail: "S11-23 probe RAM snapshot failed: \(error)").result
                }
            }
            do { try closeAgent() } catch {
                try? runner.stop()
                return failure(kind: .shutdown, requestID: requestID, detail: "agent channel could not be released: \(error)").result
            }
            do {
                try runner.stop()
            } catch {
                return failure(kind: .shutdown, requestID: requestID, detail: "profile session could not be destroyed: \(error)").result
            }
            if allowStage11AgentProbe, let probeService {
                fputs("S11_23_SESSION_RELEASED_BEFORE_DESTROY host_session_id=\(probeService.hostSessionID) hello=\(probeService.counters.hellosAccepted) time_sync_ack=\(probeService.counters.timeSyncAcks) shutdown_ack=\(probeService.counters.shutdownAcksAccepted) shutdown_done=\(probeService.counters.shutdownDoneAccepted)\n", stderr)
                fputs("S11_23_SESSION_DESTROYED\n", stderr)
            }
            var accepted = accept(.shutdown, requestID: requestID,
                                  after: transition(to: .stopped, reason: .guestShutdown, requestID: requestID))
            accepted.result.exitStatus = VMHostExitStatus.ok
            dispatched = accepted
        case .timedOut:
            let events = transition(to: .running, reason: .guestShutdown, requestID: requestID)
            var refused = reject(ControlV2ValueError(.shutdownTimeout, detail: "the guest did not confirm the shutdown"),
                                 kind: .shutdown, requestID: requestID)
            refused.result.frames = events + refused.result.frames
            dispatched = refused
        case .refused(let ackStatus, let osError):
            let events = transition(to: .running, reason: .guestShutdown, requestID: requestID)
            var refused = reject(ControlV2ValueError(.shutdownRefused, aux0: UInt64(ackStatus), aux1: UInt64(osError),
                                                     detail: "the guest agent refused the shutdown"),
                                 kind: .shutdown, requestID: requestID)
            refused.result.frames = events + refused.result.frames
            dispatched = refused
        }
        if let terminal = dispatched.terminal { remember(requestID: requestID, kind: .shutdown, response: terminal) }
        return dispatched.result
    }

    private func publishDrop(_ value: ControlV2FileTransferStatus) {
        guard var record = dropRecords[value.attachID], record.last?.isTerminal != true else { return }
        if record.last == value { return }
        record.last = value
        if record.opted { record.pending = value }
        dropRecords[value.attachID] = record
        if value.isTerminal && !record.opted { removeDrop(value.attachID) }
    }

    private func removeDrop(_ id: UInt32) {
        dropRecords[id] = nil
        dropOrder.removeAll { $0 == id }
    }

    private func finishDrop(_ id: UInt32, status: UInt16, guestStatus: UInt16 = 0, name: String = "") {
        let old = dropRecords[id]?.last
        publishDrop(ControlV2FileTransferStatus(attachID: id, status: status, guestStatus: guestStatus,
                    completed: old?.completed ?? 0, total: dropRecords[id]?.preparedTotal ?? old?.total ?? 0, name: name))
    }

    private func captureDropOutcome() {
        guard let service = activeAgentService, let outcome = service.takeFileTransferOutcome(), let id = activeDropID else { return }
        activeDropID = nil
        let progress = service.fileTransferFinalProgress
        if var record = dropRecords[id] {
            var last = record.last ?? ControlV2FileTransferStatus(attachID: id, status: 2)
            last.completed = UInt64(progress.completed); last.total = UInt64(progress.total)
            record.last = last; dropRecords[id] = record
        }
        switch outcome {
        case .saved(let name): finishDrop(id, status: 16, name: name)
        case .rejected(let status): finishDrop(id, status: 18, guestStatus: status)
        case .failed(let status): finishDrop(id, status: 19, guestStatus: status)
        case .cancelled: finishDrop(id, status: 20)
        case .timedOut: finishDrop(id, status: 21)
        case .interrupted: finishDrop(id, status: 22)
        }
    }

    /// Only remove a terminal record once its bytes fit in the connection's bounded output queue.
    func takeDropStatus(fitting capacity: Int) -> [UInt8]? {
        for id in dropOrder {
            guard let value = dropRecords[id]?.pending else { continue }
            let bytes = ControlV2Frame(response: .fileTransferStatus(value), requestID: 0).encoded()
            guard bytes.count <= capacity else { return nil }
            if value.isTerminal { removeDrop(id) } else { dropRecords[id]?.pending = nil }
            return bytes
        }
        return nil
    }

    private func invalidateDrops() {
        captureDropOutcome()
        for entry in drops { Darwin.close(entry.descriptor) }
        drops.removeAll()
        preparedDrop = nil
        activeDropID = nil
        for id in dropOrder { finishDrop(id, status: 22) }
        dropEpoch = nil
        dropGeneration &+= 1
    }

    /// Runs only on the control loop. A revision changes for every accepted HELLO and agent loss.
    private func synchronizeDropEpoch() {
        captureDropOutcome()
        guard let service = activeAgentService, service.canAcceptFileDrop else {
            if dropEpoch != nil { invalidateDrops() }
            return
        }
        let epoch = (ObjectIdentifier(service), service.capabilityEventRevision)
        if let previous = dropEpoch, previous.0 != epoch.0 || previous.1 != epoch.1 { invalidateDrops() }
        dropEpoch = epoch
    }

    func serviceFileDrops() throws {
        synchronizeDropEpoch()
        if let (generation, id, prepared) = dropMailbox.take() {
            dropWorkerActive = false
            workerDropID = nil
            if generation == dropGeneration, dropEpoch != nil, dropRecords[id]?.last?.isTerminal != true, dropRecords[id] != nil {
                if let prepared {
                    preparedDrop = (id, prepared)
                    if var record = dropRecords[id] {
                        record.preparedTotal = UInt64(prepared.byteCount)
                        dropRecords[id] = record
                    }
                } else { finishDrop(id, status: 17) }
            }
        }
        guard dropEpoch != nil else { return }
        if state == .running, let (id, prepared) = preparedDrop, let service = activeAgentService,
           activeDropID == nil, try service.beginFileTransfer(prepared) {
            preparedDrop = nil
            activeDropID = id
            publishDrop(ControlV2FileTransferStatus(attachID: id, status: 2, total: UInt64(service.fileTransferProgress?.total ?? 0)))
        }
        if let id = activeDropID, let service = activeAgentService, let progress = service.fileTransferProgress {
            publishDrop(ControlV2FileTransferStatus(attachID: id, status: service.fileTransferAwaitingGuest ? 3 : 2,
                        completed: UInt64(progress.completed), total: UInt64(progress.total)))
        }
        guard state == .running, preparedDrop == nil, !dropWorkerActive, !drops.isEmpty,
              activeDropID == nil else { return }
        let entry = drops.removeFirst()
        let generation = dropGeneration
        let mailbox = dropMailbox
        let prepare = prepareDrop
        dropWorkerActive = true
        workerDropID = entry.requestID
        publishDrop(ControlV2FileTransferStatus(attachID: entry.requestID, status: 1))
        DispatchQueue.global(qos: .utility).async {
            let prepared = try? prepare(entry.descriptor, UInt64(entry.requestID))
            mailbox.publish(generation, entry.requestID, prepared)
        }
    }

    // MARK: ATTACH_RESOURCE (section 8)

    private func attachResource(_ attach: ControlV2Attach, descriptor: Int32?, requestID: UInt32) -> Dispatched {
        func refuse(_ error: ControlV2ValueError) -> Dispatched {
            closeDescriptor(descriptor)
            return reject(error, kind: .attachResource, requestID: requestID)
        }
        guard let descriptor else { return refuse(ControlV2ValueError(.invalidResource)) } // the decoder makes this unreachable
        let role = ControlV2Role(rawValue: attach.role)
        // Admissibility (table 7.2): drop_file only while running or paused, the other roles only before START.
        if role == .dropFile {
            guard state == .running || state == .paused else { return refuse(ControlV2ValueError(.invalidState)) }
        } else {
            guard state == .stopped else { return refuse(ControlV2ValueError(.invalidState)) }
            guard configuration != nil else { return refuse(ControlV2ValueError(.notConfigured)) }
        }
        if role == .dropFile {
            synchronizeDropEpoch()
            guard dropEpoch != nil else {
                return refuse(ControlV2ValueError(.unsupportedNoAgent, detail: "no guest agent with the FILE_DROP capability"))
            }
        }
        // 1. Role and index.
        guard let role, let configuration = configuration else {
            return refuse(ControlV2ValueError(.invalidResource, aux0: UInt64(attach.role), detail: "unknown role"))
        }
        let slotIsValid: Bool
        switch role {
        case .bootMedia: slotIsValid = attach.index == 0 && configuration.bootMedia == 1
        case .disk: slotIsValid = Int(attach.index) < configuration.disks.count && configuration.disks[Int(attach.index)].source == 2
        case .sharedFolderRoot: slotIsValid = Int(attach.index) < configuration.sharedFolders.count
        case .dropFile: slotIsValid = attach.index == 0
        }
        guard slotIsValid else {
            return refuse(ControlV2ValueError(.invalidResource, aux0: UInt64(attach.role), detail: "no such resource slot"))
        }
        // 2. A filled slot; the number of drop_file descriptors.
        if role == .dropFile {
            if dropRecords.count >= 8 || drops.count + (dropWorkerActive ? 1 : 0) >= 8 {
                return refuse(ControlV2ValueError(.resourceLimit, detail: "too many drop_file descriptors"))
            }
        } else if attached[attach.role]?[attach.index] != nil {
            return refuse(ControlV2ValueError(.resourceConflict, aux0: UInt64(attach.role), aux1: UInt64(attach.index),
                                              detail: "slot already holds a descriptor"))
        }
        // 3. fstat and the access mode.
        var info = stat()
        guard fstat(descriptor, &info) == 0 else {
            return refuse(ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: errno)), detail: "fstat"))
        }
        let type = info.st_mode & S_IFMT
        let typeOK = role == .sharedFolderRoot ? type == S_IFDIR : type == S_IFREG
        guard typeOK else {
            return refuse(ControlV2ValueError(.invalidResource, aux0: UInt64(attach.role), detail: "wrong file type"))
        }
        let flags = fcntl(descriptor, F_GETFL)
        guard flags >= 0 else {
            return refuse(ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: errno)), detail: "fcntl"))
        }
        let writableExpected = role == .disk && configuration.disks[Int(attach.index)].writable == 1
        let accessMode = flags & O_ACCMODE
        guard accessMode == (writableExpected ? O_RDWR : O_RDONLY) else {
            return refuse(ControlV2ValueError(.invalidResource, aux0: UInt64(attach.role), detail: "wrong access mode"))
        }
        // ACK confirms queue admission, not delivery to the guest.
        if role == .dropFile {
            dropRecords[requestID] = DropRecord(opted: attach.fileStatusEvents)
            dropOrder.append(requestID)
            drops.append(DropEntry(descriptor: descriptor, requestID: requestID))
            return accept(.attachResource, requestID: requestID)
        }
        var slots = attached[attach.role] ?? [:]
        slots[attach.index] = descriptor
        attached[attach.role] = slots
        return accept(.attachResource, requestID: requestID)
    }

    /// A failure noticed outside a request (a failed ABI call while polling): `failed`, a fatal `ERROR host_failure` that no request
    /// caused (request ID 0, failed_kind 0), status 6 (sections 5, 11).
    func hostFailure(detail: String) -> LifecycleOutput {
        var frames = transition(to: .failed, reason: .hostFailure, requestID: 0)
        let report = ControlV2ErrorReport(code: .hostFailure, failedKind: 0, flags: ControlV2ErrorReport.flagFatal,
                                          state: state.rawValue, detail: detail)
        frames.append(ControlV2Frame(response: .error(report), requestID: 0))
        return LifecycleOutput(frames: frames, exitStatus: VMHostExitStatus.failed)
    }

    // MARK: frames

    func closeDescriptor(_ descriptor: Int32?) {
        if let descriptor { Darwin.close(descriptor) }
    }

    func errorReport(_ code: ControlV2ErrorCode, kind: ControlV2Kind, flags: UInt16 = 0, aux0: UInt64 = 0, aux1: UInt64 = 0,
                             detail: String = "") -> ControlV2ErrorReport {
        ControlV2ErrorReport(code: code, failedKind: kind.rawValue, flags: flags, state: state.rawValue, aux0: aux0, aux1: aux1,
                             detail: detail)
    }

    private func errorFrame(_ code: ControlV2ErrorCode, kind: ControlV2Kind, requestID: UInt32) -> ControlV2Frame {
        ControlV2Frame(response: .error(errorReport(code, kind: kind)), requestID: requestID)
    }

    /// A non-fatal refusal: the state does not change.
    func reject(_ error: ControlV2ValueError, kind: ControlV2Kind, requestID: UInt32) -> Dispatched {
        let report = errorReport(error.code, kind: kind, aux0: error.aux0, aux1: error.aux1, detail: error.detail)
        var dispatched = Dispatched()
        dispatched.result.frames = [ControlV2Frame(response: .error(report), requestID: requestID)]
        dispatched.terminal = .error(report)
        return dispatched
    }

    func accept(_ kind: ControlV2Kind, requestID: UInt32, after events: [ControlV2Frame] = []) -> Dispatched {
        let ack = ControlV2Ack(ackedKind: kind.rawValue, state: state.rawValue)
        var dispatched = Dispatched()
        dispatched.result.frames = events + [ControlV2Frame(response: .ack(ack), requestID: requestID)]
        dispatched.terminal = .ack(ack)
        return dispatched
    }

    /// The `STATE_CHANGED` event of a transition; it goes before the terminal frame of the request (section 5).
    func transition(to next: ControlV2State, reason: ControlV2Reason, requestID: UInt32) -> [ControlV2Frame] {
        let from = state
        state = next
        lastReason = reason.rawValue
        return [ControlV2Frame(response: .stateChanged(from: from.rawValue, to: next.rawValue, reason: reason.rawValue),
                               requestID: requestID)]
    }

    /// `failed` (section 7.1): STATE_CHANGED to `failed`, then a fatal `ERROR host_failure` with the same request ID; status 6.
    func failure(kind: ControlV2Kind, requestID: UInt32, detail: String) -> Dispatched {
        var frames = transition(to: .failed, reason: .hostFailure, requestID: requestID)
        let report = errorReport(.hostFailure, kind: kind, flags: ControlV2ErrorReport.flagFatal, detail: detail)
        frames.append(ControlV2Frame(response: .error(report), requestID: requestID))
        var dispatched = Dispatched()
        dispatched.result = LifecycleOutput(frames: frames, exitStatus: VMHostExitStatus.failed)
        return dispatched
    }
}
