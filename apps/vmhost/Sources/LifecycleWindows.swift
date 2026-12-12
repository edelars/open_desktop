import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

// Profile 128 `windows-x64` in the state machine (protocols/control/INSTALL_MESSAGES.md, docs/decisions/ADR-0034-windows-install-from-iso-route.md):
// `PREPARE_INSTALL`, `FINISH_INSTALL`, the rules of `START` and `STOP`, and the events `INSTALL_PHASE` and `PROGRESS` of a child process.
//
// What this file does NOT do: it does not read `install/state.json`, does not look at the target disk, does not decide whether a disk is
// untouched and has no table of what `START` does for a state. The child (`od-runner windows-install status|prepare|run|finish`) does:
// `status --boot-media` prints the decision of `od_install::start::decide_start`, `prepare` answers `install_exists` with the phase, and
// Lifecycle executes what it prints. The only checks made here are those of the protocol: state, fields, the descriptor of the medium, the
// existence of the disk image. One reading of the file stays here because only VMHost knows it: unattended `installing` while this process
// holds the lock and no child of it runs is the trace of a dead owner and is shown as `failed` (`effective`).

/// A `PREPARE_INSTALL` in flight (INSTALL_MESSAGES.md 2). The request ID is in `Lifecycle.inFlight`.
struct PrepareFlight {
    var requestID: UInt32
    var mode: InstallMode
    var step: UInt32 = 0
    var attempt: UInt32 = 0
    var completed: UInt64 = 0
    var total: UInt64 = 0
    var progressDirty = false
    var lastProgressNs: UInt64
}

/// A `run` of the child that `START` began.
struct InstallRun {
    /// The mode of the installation; nil when the run is the installed system.
    var mode: InstallMode?
    var isInstallation: Bool { mode != nil }
    var attempt: UInt32
    var restarts: UInt32 = 0
    /// `INSTALL_PHASE(completed)` has been sent: the exit must not send it again.
    var completedSent = false
}

extension Lifecycle {
    // MARK: small helpers

    var isWindowsProfile: Bool { configuration?.machineProfile == ControlV2Configure.windowsX64Profile }

    /// `GUEST_DELIVERY` of the input `ACCEPT` (INSTALL_MESSAGES.md 7): known after `CONFIGURE`, true only for profile 128 with a helper.
    ///
    /// `1` for profile 128 in every mode (INSTALL_MESSAGES.md 7): the `ACCEPT` is sent once per connection and `PREPARE_INSTALL` may change the
    /// mode later. During an unattended installation the executor has no input channel and VMHost takes the records and discards them with a
    /// counter (`WindowsMachineRunner.inputRecordsDiscardedUnattended`).
    var guestDelivery: Bool? {
        guard let configuration else { return nil }
        return configuration.machineProfile == ControlV2Configure.windowsX64Profile && windows != nil
    }

    /// A long operation of the child is going on: the I/O loop must not sleep long.
    var windowsBusy: Bool {
        prepareFlight != nil || (state == .running && installRun != nil) || (state == .running && isWindowsProfile && windows?.isRunActive == true)
    }

    private func phaseFrame(_ phase: InstallPhase, step: UInt32 = 0, attempt: UInt32, restarts: UInt32 = 0,
                            reason: InstallFailureReason? = nil, flags: UInt32 = 0, requestID: UInt32) -> ControlV2Frame {
        ControlV2Frame(response: .installPhase(ControlV2InstallPhase(phase, step: step, attempt: attempt, restarts: restarts,
                                                                     reason: reason, flags: flags)), requestID: requestID)
    }

    /// The file says `installing` of an unattended installation while this very process holds the lock and runs no child: the owner is
    /// dead, and the file is read as `failed`/`runner_exited` (INSTALL_MESSAGES.md 2, item 5). The helper cannot tell the holder from a stranger.
    private func effective(_ status: WindowsInstallStatus) -> WindowsInstallStatus {
        guard status.phase == .installing, (status.mode ?? .unattended) == .unattended else { return status }
        var failed = status
        failed.phase = .failed
        failed.failureReason = status.failureReason ?? .runnerExited
        return failed
    }

    private func modeFlags(_ mode: InstallMode?) -> UInt32 { mode == .manual ? ControlV2InstallPhase.flagManual : 0 }

    private func requestUnavailable(_ detail: String, kind: ControlV2Kind, requestID: UInt32, errno code: Int32 = 0) -> Dispatched {
        reject(ControlV2ValueError(.ioError, aux0: UInt64(UInt32(bitPattern: code)), detail: detail), kind: kind, requestID: requestID)
    }

    // MARK: snapshot after CONFIGURE

    /// The snapshot after `CONFIGURE`. A `status` that does not answer is an error (the client waits for the snapshot): the caller refuses the
    /// `CONFIGURE` with `io_error` and the client may repeat it.
    func installSnapshotFrames() throws -> [ControlV2Frame] {
        guard let windows else { return [] }
        let raw = try windows.queryStatus()
        knownInstall = raw
        let status = effective(raw)
        let reason = status.phase == .failed ? status.failureReason : nil
        return [phaseFrame(status.phase, attempt: status.attempt, restarts: status.phase == .installing ? status.restarts : 0,
                           reason: reason, flags: ControlV2InstallPhase.flagSnapshot | modeFlags(status.mode), requestID: 0)]
    }

    // MARK: START and STOP checks

    func windowsStartChecks(_ configuration: ControlV2Configure) -> ControlV2ValueError? {
        // The disk gate does not apply (ADR-0034, D10) and `boot_media = 1` is allowed. The rest of 7.3 keeps its order.
        let unsupported: [(Bool, UInt64, String)] = [
            (configuration.network == 1 && natMAC == nil, 12, "network MAC"), (configuration.audio != 0, 13, "audio"),
            (configuration.clipboardSync != 0, 14, "clipboard_sync"), (!configuration.sharedFolders.isEmpty, 17, "shared folders"),
        ]
        if let first = unsupported.first(where: { $0.0 }) {
            return ControlV2ValueError(.unsupported, aux0: first.1, detail: "\(first.2) is not available on profile 128")
        }
        let limitMiB = hostMemoryBytes / 2 / (1024 * 1024)
        if UInt64(configuration.memoryMiB) > limitMiB {
            return ControlV2ValueError(.hostMemoryExceeded, aux0: UInt64(configuration.memoryMiB), aux1: limitMiB,
                                       detail: "memory_mib is above half of the host memory")
        }
        if let problem = diskImageProblem(configuration) { return problem }
        return nil
    }

    /// Item 4 of 7.3: the image of slot 0 exists and is a regular file.
    private func diskImageProblem(_ configuration: ControlV2Configure) -> ControlV2ValueError? {
        guard let bundlePath, let disk = configuration.disks.first else { return nil }
        let path = bundlePath + "/disks/" + String(decoding: disk.name, as: UTF8.self)
        var info = stat()
        guard stat(path, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG else {
            return ControlV2ValueError(.diskImageUnavailable, aux0: 0, detail: "the disk image is missing or is not a regular file")
        }
        return nil
    }

    // MARK: PREPARE_INSTALL

    func prepareInstall(_ value: ControlV2PrepareInstall, requestID: UInt32) -> Dispatched {
        defer { value.password.wipe() }
        let kind = ControlV2Kind.prepareInstall
        // 1. State.
        if state == .shuttingDown { return reject(ControlV2ValueError(.operationInProgress), kind: kind, requestID: requestID) }
        guard state == .stopped else { return reject(ControlV2ValueError(.invalidState), kind: kind, requestID: requestID) }
        guard let configuration else { return reject(ControlV2ValueError(.notConfigured), kind: kind, requestID: requestID) }
        guard configuration.machineProfile == ControlV2Configure.windowsX64Profile, let windows else {
            return reject(ControlV2ValueError(.unsupported, aux0: 0, detail: "PREPARE_INSTALL belongs to profile 128"), kind: kind, requestID: requestID)
        }
        // 2. Fields.
        if let violation = value.validate() { return reject(violation, kind: kind, requestID: requestID) }
        // The confirmation `discard_target` (INSTALL_MESSAGES.md 2, 5) is checked by the helper: it gets the bit as `--discard-target` and
        // answers `install_exists` with the phase (3, 4 or 5) in `error.phase`; the answer is shown in `aux0` (`preparationError`).
        // 3. The medium.
        guard let descriptor = attached[ControlV2Role.bootMedia.rawValue]?[0] else {
            return reject(ControlV2ValueError(.invalidResource, aux0: UInt64(ControlV2Role.bootMedia.rawValue), detail: "no boot_media descriptor"),
                          kind: kind, requestID: requestID)
        }
        // 4. The image of the disk.
        if let problem = diskImageProblem(configuration) { return reject(problem, kind: kind, requestID: requestID) }
        // 5 and 6 (the state of the installation, the target, the space) are the child's: it prints `install_exists` or `insufficient_space`.
        let request = WindowsPrepareRequest(bootMediaDescriptor: descriptor, mode: value.mode, user: value.user, password: value.password,
                                        discardTarget: value.discardTarget)
        do {
            try windows.beginPrepare(request)
        } catch {
            // Every failure to begin (the helper, a pipe, the password pipe) is `io_error`, the errno in `aux0` when there is one (REVIEW-vmhost A6).
            var code: Int32 = 0
            if case .spawnFailed(_, let value)? = error as? WindowsHelperError { code = value }
            return requestUnavailable("runner_unavailable: the od-runner helper could not be started (\(error))", kind: kind, requestID: requestID, errno: code)
        }
        prepareFlight = PrepareFlight(requestID: requestID, mode: value.mode, lastProgressNs: clock())
        inFlight = (requestID, kind)
        // No frame now: the events and the terminal answer come from `serviceWindows`.
        return Dispatched()
    }

    private func preparationError(_ end: WindowsPrepareEnd, flight: PrepareFlight) -> ControlV2ValueError {
        switch end.result?.errorCode {
        case "media_invalid"?:
            return ControlV2ValueError(.mediaInvalid, aux0: 0, detail: "the medium cannot be used")
        case "install_exists"?:
            return ControlV2ValueError(.installExists, aux0: installExistsAux0(end.result), detail: "the target already holds an installation")
        case "insufficient_space"?:
            return ControlV2ValueError(.insufficientSpace, aux0: end.result?.errorRequired ?? 0, aux1: end.result?.errorAvailable ?? 0,
                                       detail: "not enough free space for the installation media")
        case "busy"?:
            return ControlV2ValueError(.busy, detail: "the bundle lock is held by another process")
        default:
            // `prepare_failed`, an unknown code, no result at all (a crash): the preparation began and did not end.
            let how = end.exit.exitedNormally ? "exit \(end.exit.code)" : "signal \(end.exit.signal)"
            return ControlV2ValueError(.installFailed, aux0: UInt64(flight.step), aux1: 0,
                                       detail: "prepare failed (\(end.result?.errorCode ?? how))")
        }
    }

    /// `aux0` of `install_exists` (INSTALL_MESSAGES.md 5): the phase that stopped the operation, 3, 4 or 5, from `error.phase` (or the `phase`
    /// of the result); 0 is "the installed disk without a state".
    private func installExistsAux0(_ result: WindowsHelperResult?) -> UInt64 {
        if let phase = result?.errorPhase, [InstallPhase.installing, .completed, .failed].contains(phase) { return UInt64(phase.rawValue) }
        if result?.phase == "completed" { return UInt64(InstallPhase.completed.rawValue) }
        return 0
    }

    private func servicePrepare(_ flight: PrepareFlight) -> LifecycleOutput {
        guard let windows else { return LifecycleOutput() }
        var flight = flight
        let (events, end) = windows.pollPrepare()
        var frames: [ControlV2Frame] = []
        for event in events {
            switch event {
            case .phase(let phase, let step, let attempt, _):
                guard phase == .preparing else { continue }
                if step != flight.step || attempt != flight.attempt {
                    flight.step = step
                    flight.attempt = attempt
                    // A line without an attempt (0) is not sent as a phase (REVIEW-vmhost A5); the steps still count for PROGRESS.
                    if attempt >= 1 { frames.append(phaseFrame(.preparing, step: step, attempt: attempt, flags: modeFlags(flight.mode), requestID: flight.requestID)) }
                }
            case .progress(let step, let completed, let total):
                flight.step = step == 0 ? flight.step : step
                flight.completed = completed
                flight.total = total
                flight.progressDirty = true
            case .result:
                break
            }
        }
        let now = clock()
        // At most 10 a second for a changed value, and at least one in `installProgressRepeatNs` even when nothing changed
        // (the child may be silent while it syncs nine gigabytes: the liveness is the host's timer, not the child's output).
        let since = now &- flight.lastProgressNs
        if (flight.progressDirty && since >= 100_000_000) || since >= installProgressRepeatNs || end != nil && flight.progressDirty {
            frames.append(ControlV2Frame(response: .progress(requestKind: UInt32(ControlV2Kind.prepareInstall.rawValue),
                                                             completed: flight.completed, total: flight.total), requestID: flight.requestID))
            flight.lastProgressNs = now
            flight.progressDirty = false
        }
        guard let end else {
            prepareFlight = flight
            return LifecycleOutput(frames: frames)
        }
        // The end of the operation: INSTALL_PHASE and then the terminal answer (v2 5).
        prepareFlight = nil
        inFlight = nil
        let kind = ControlV2Kind.prepareInstall
        let succeeded = end.exit.exitedNormally && end.exit.code == 0 && end.result?.ok != false
        if succeeded {
            // The attempt of `prepared` comes from the helper's own answer (the result line, else `status`), never from a guess: a phase with
            // attempt 0 is a protocol error for the client and is not sent (REVIEW-vmhost A5).
            var attempt = end.result?.attempt ?? 0
            if attempt == 0, let status = try? windows.queryStatus(), status.attempt >= 1 { attempt = status.attempt }
            if attempt == 0 { attempt = flight.attempt }
            knownInstall = WindowsInstallStatus(phase: .prepared, mode: flight.mode, attempt: attempt)
            if attempt >= 1 {
                frames.append(phaseFrame(.prepared, attempt: attempt, flags: modeFlags(flight.mode), requestID: flight.requestID))
            } else {
                fputs("od-vmhost: windows runner: no attempt number from the helper; INSTALL_PHASE(prepared) is not sent\n", stderr)
            }
            let ack = ControlV2Ack(ackedKind: kind.rawValue, state: state.rawValue)
            frames.append(ControlV2Frame(response: .ack(ack), requestID: flight.requestID))
            remember(requestID: flight.requestID, kind: kind, response: .ack(ack))
        } else {
            let error = preparationError(end, flight: flight)
            // A preparation refused because the markers proved the installation complete: the phase `completed` comes before the error
            // (INSTALL_MESSAGES.md 2, REVIEW-vmhost A3).
            // Only when the state really passed to `completed` here: the client did not know `completed` before (the snapshot of CONFIGURE or an
            // earlier event). A PREPARE_INSTALL of an installation that is `completed` already is an `install_exists` and nothing else: there was
            // no transition, so no INSTALL_PHASE (the client has the phase since the snapshot; REVIEW-vmhost, confirming review item 2).
            let wasCompleted = knownInstall?.phase == .completed
            if error.code == .installExists, error.aux0 == UInt64(InstallPhase.completed.rawValue), let status = try? windows.queryStatus(),
               status.phase == .completed, status.attempt >= 1 {
                knownInstall = status
                if !wasCompleted {
                    frames.append(phaseFrame(.completed, attempt: status.attempt, restarts: status.restarts,
                                             flags: modeFlags(status.mode) | (status.mode == .manual ? 0 : completionFlags(recorded: status.completionSource ?? "")), requestID: flight.requestID))
                }
            }
            let report = errorReport(error.code, kind: kind, aux0: error.aux0, aux1: error.aux1, detail: error.detail)
            frames.append(ControlV2Frame(response: .error(report), requestID: flight.requestID))
            remember(requestID: flight.requestID, kind: kind, response: .error(report))
        }
        return LifecycleOutput(frames: frames)
    }

    // MARK: FINISH_INSTALL

    func finishInstall(requestID: UInt32) -> Dispatched {
        let kind = ControlV2Kind.finishInstall
        if state == .shuttingDown { return reject(ControlV2ValueError(.operationInProgress), kind: kind, requestID: requestID) }
        guard state == .stopped else { return reject(ControlV2ValueError(.invalidState), kind: kind, requestID: requestID) }
        guard let configuration else { return reject(ControlV2ValueError(.notConfigured), kind: kind, requestID: requestID) }
        guard configuration.machineProfile == ControlV2Configure.windowsX64Profile, let windows else {
            return reject(ControlV2ValueError(.unsupported, aux0: 0, detail: "FINISH_INSTALL belongs to profile 128"), kind: kind, requestID: requestID)
        }
        // The state file and the check of the target (GPT, ESP, bootmgfw.efi, BCD) are the child's.
        let result: WindowsHelperResult
        do { result = try windows.finishInstall() } catch {
            return requestUnavailable("od-runner finish did not answer", kind: kind, requestID: requestID)
        }
        guard result.ok else {
            switch result.errorCode {
            case "install_incomplete"?:
                let checks = ["no_gpt", "no_esp", "esp_unreadable", "no_bootmgfw", "no_bcd"]
                // A check that this VMHost does not know is not told as `aux0 = 0` (outside 1...5): it is `io_error`.
                guard let index = checks.firstIndex(of: result.errorCheck ?? "").map({ UInt64($0 + 1) }) else {
                    return requestUnavailable("finish: unknown check \(result.errorCheck ?? "none")", kind: kind, requestID: requestID)
                }
                return reject(ControlV2ValueError(.installIncomplete, aux0: index, detail: "the target does not look installed"), kind: kind, requestID: requestID)
            case "install_not_prepared"?:
                return reject(ControlV2ValueError(.installNotPrepared, aux0: 0, detail: "no installation state"), kind: kind, requestID: requestID)
            case "install_exists"?:
                return reject(ControlV2ValueError(.installExists, aux0: 4, detail: "the installation is already completed"), kind: kind, requestID: requestID)
            case "unsupported"?:
                return reject(ControlV2ValueError(.unsupported, aux0: 1, detail: "only a manual installation is finished by the user"), kind: kind, requestID: requestID)
            case "disk_image_unavailable"?:
                return reject(ControlV2ValueError(.diskImageUnavailable, aux0: 0, detail: "the disk image is missing"), kind: kind, requestID: requestID)
            default:
                return requestUnavailable("finish failed (\(result.errorCode ?? "no code"))", kind: kind, requestID: requestID)
            }
        }
        let attempt = (try? windows.queryStatus())?.attempt ?? knownInstall?.attempt ?? 0
        knownInstall = WindowsInstallStatus(phase: .completed, mode: .manual, attempt: attempt, completionSource: "user")
        return accept(kind, requestID: requestID, after: [phaseFrame(.completed, attempt: attempt, flags: ControlV2InstallPhase.flagManual, requestID: requestID)])
    }

    // MARK: START

    func windowsStart(_ configuration: ControlV2Configure, requestID: UInt32) -> Dispatched {
        guard let windows else { return reject(ControlV2ValueError(.unsupported, aux0: 0), kind: .start, requestID: requestID) }
        let status: WindowsInstallStatus
        do { status = try windows.queryStatus(bootMedia: configuration.bootMedia == 1) } catch {
            return requestUnavailable("runner_unavailable: the installation state cannot be read (\(error))", kind: .start, requestID: requestID)
        }
        knownInstall = status
        // What `START` does is the helper's decision (`od_install::start::decide_start`, INSTALL_MESSAGES.md 6): VMHost executes it. A helper
        // that gives none is not a state of the machine: `io_error`.
        guard let decision = status.start else {
            let said = status.errorMessage.map { ": " + String($0.prefix(160)) } ?? ""
            return requestUnavailable("od-runner status gave no start decision\(said)", kind: .start, requestID: requestID)
        }
        let mode = status.mode ?? .unattended
        let isInstallation: Bool
        switch decision.action {
        case .notPrepared:
            return reject(ControlV2ValueError(.installNotPrepared, aux0: decision.aux0, detail: "start refused: the installation is not prepared"),
                          kind: .start, requestID: requestID)
        case .install, .resumeInstall:
            isInstallation = true
        case .installed:
            // The installed system; the child clears `install/` when the decision says so, and the client drops `boot_media`.
            isInstallation = false
        }
        let options = WindowsRunOptions(memoryMiB: UInt32(configuration.memoryMiB), vcpuCount: configuration.vcpuCount,
                                        installMode: isInstallation ? mode : nil, natMAC: configuration.network == 1 ? natMAC : nil,
                                        dataDisks: configuration.disks.dropFirst().map { String(decoding: $0.name, as: UTF8.self) })
        do {
            try windows.startRun(options)
        } catch {
            var code: Int32 = 0
            if case .spawnFailed(_, let value)? = error as? WindowsHelperError { code = value }
            // A start that failed leaves the phase as it was (`prepared` in both modes) and answers `io_error` with the errno in `aux0`; no
            // INSTALL_PHASE is sent (reason 9 is reserved, REVIEW-contracts-3 A5): `installing` begins only after a successful start.
            return requestUnavailable("runner_unavailable: the od-runner helper could not be started", kind: .start, requestID: requestID, errno: code)
        }
        do {
            try runner.start(profile: configuration.machineProfile, screens: Int(configuration.displayScreens))
        } catch {
            _ = windows.stopRun()
            try? runner.stop()
            return failure(kind: .start, requestID: requestID, detail: "profile session could not be created: \(error)")
        }
        // A child that refuses its arguments or its state dies at once (exit 1, 3 or 4). A short look catches it, so that `START` is not
        // acknowledged for a machine that was never started.
        if let refusal = earlyRunFailure(windows) {
            _ = windows.stopRun()
            try? runner.stop()
            return reject(refusal, kind: .start, requestID: requestID)
        }
        installRun = InstallRun(mode: isInstallation ? mode : nil, attempt: status.attempt)
        var frames: [ControlV2Frame] = []
        if isInstallation {
            frames.append(phaseFrame(.installing, attempt: status.attempt, restarts: 0, flags: modeFlags(mode), requestID: requestID))
        }
        return accept(.start, requestID: requestID, after: frames + transition(to: .running, reason: .user, requestID: requestID))
    }

    /// Looks at the child for a moment (`earlyExitWindowNs`). nil: it lives, or it ended with success.
    private func earlyRunFailure(_ windows: WindowsInstallControlling) -> ControlV2ValueError? {
        let deadline = clock() &+ earlyExitWindowNs
        while true {
            let (events, exit) = windows.pollRun()
            pendingRunEvents += events
            if let exit {
                if exit.exit.exitedNormally, exit.exit.code == 0 { return nil }
                switch exit.result?.errorCode {
                case "install_not_prepared"?:
                    return ControlV2ValueError(.installNotPrepared, aux0: 0, detail: "the runner found no installation to run")
                case "busy"?:
                    return ControlV2ValueError(.busy, detail: "the bundle lock is held by another process")
                case "unsupported"?:
                    return ControlV2ValueError(.unsupported, aux0: 0, detail: "this od-runner cannot run the machine (build without the fixture feature)")
                default:
                    let how = exit.exit.exitedNormally ? "exit \(exit.exit.code)" : "signal \(exit.exit.signal)"
                    let said = exit.result?.errorCode.map { " [\($0)\(exit.result?.errorMessage.map { ": " + String($0.prefix(160)) } ?? "")]" } ?? ""
                    return ControlV2ValueError(.ioError, aux0: 0, detail: "runner_unavailable: the od-runner helper ended at once (\(how))\(said)")
                }
            }
            if clock() >= deadline { return nil }
            usleep(5_000)
        }
    }

    // MARK: STOP

    func windowsStop(requestID: UInt32) -> Dispatched {
        guard let windows else { return reject(ControlV2ValueError(.unsupported), kind: .stop, requestID: requestID) }
        do { try closeAgent() } catch {
            _ = windows.stopRun()
            try? runner.stop()
            return failure(kind: .stop, requestID: requestID, detail: "agent channel could not be released: \(error)")
        }
        // SIGTERM, the grace, SIGKILL: the child is reaped when this returns; the order of the frames is that of v2 6.4.
        let ended = windows.stopRun()
        let events = windows.pollRun().events + pendingRunEvents
        pendingRunEvents = []
        let run = installRun
        installRun = nil
        do { try runner.stop() } catch {
            return failure(kind: .stop, requestID: requestID, detail: "profile session could not be destroyed: \(error)")
        }
        var frames: [ControlV2Frame] = []
        if let run, run.mode == .unattended {
            // An unfinished unattended installation becomes `failed`: `host_stop` after a clean SIGTERM end, `runner_exited` after SIGKILL
            // (the file then reads so). A completion that was accepted before the signal wins.
            let sawCompleted = events.contains { if case .phase(.completed, _, _, _) = $0 { return true } else { return false } }
            if run.completedSent || sawCompleted || ended.result?.phase == "completed" && ended.result?.ok == true {
                if !run.completedSent { frames.append(phaseFrame(.completed, attempt: run.attempt, restarts: run.restarts, flags: completionFlags(), requestID: requestID)) }
            } else {
                let clean = ended.exit.exitedNormally && (ended.exit.code == 5 || ended.result?.errorCode == "host_stop")
                frames.append(phaseFrame(.failed, attempt: run.attempt, restarts: run.restarts, reason: clean ? .hostStop : .runnerExited, requestID: requestID))
            }
        }
        if ended.nvmeFlushFailed {
            var failed = failure(kind: .stop, requestID: requestID, detail: "NVMe write cache could not be flushed")
            failed.result.frames = frames + failed.result.frames
            return failed
        }
        var accepted = accept(.stop, requestID: requestID, after: frames + transition(to: .stopped, reason: .user, requestID: requestID))
        accepted.result.exitStatus = VMHostExitStatus.ok
        return accepted
    }

    /// `test_source` (INSTALL_MESSAGES 3) says that the completion was accepted by the COM1 marker (`completion.source = com1_marker`). The opt-in
    /// flag only allows it: the source is what the helper recorded (`status`), so a completion proven by the payload marker never carries the flag.
    /// No answer from `status`: no flag.
    private func completionFlags(recorded source: String? = nil) -> UInt32 {
        guard let windows, windows.com1CompletionTest else { return 0 }
        let actual = source ?? (try? windows.queryStatus())?.completionSource
        return actual == "com1_marker" ? ControlV2InstallPhase.flagTestSource : 0
    }

    // MARK: events of the child (called by the I/O loop on every pass)

    /// PROGRESS and INSTALL_PHASE of a `PREPARE_INSTALL` in flight; the phases of a `run`; the end of a `run` that the machine reached by
    /// itself (the guest shut down, or the child died). Returns frames in the order they must be sent.
    func serviceWindows() -> LifecycleOutput {
        if let flight = prepareFlight { return servicePrepare(flight) }
        guard state == .running, isWindowsProfile, let windows, installRun != nil || windows.isRunActive else { return LifecycleOutput() }
        let (events, exit) = windows.pollRun()
        var frames: [ControlV2Frame] = []
        for event in pendingRunEvents + events {
            guard case .phase(let phase, _, let attempt, let restarts) = event, var run = installRun, run.isInstallation else { continue }
            switch phase {
            case .installing:
                guard restarts != run.restarts else { continue }
                run.restarts = restarts
                if attempt != 0 { run.attempt = attempt }
                installRun = run
                frames.append(phaseFrame(.installing, attempt: run.attempt, restarts: restarts, flags: modeFlags(run.mode), requestID: 0))
            case .completed where run.mode == .unattended && !run.completedSent:
                run.completedSent = true
                if attempt != 0 { run.attempt = attempt }
                installRun = run
                frames.append(phaseFrame(.completed, attempt: run.attempt, restarts: run.restarts, flags: completionFlags(), requestID: 0))
            default:
                break
            }
        }
        pendingRunEvents = []
        guard let exit else { return LifecycleOutput(frames: frames) }
        let ended = windowsRunEnded(exit)
        return LifecycleOutput(frames: frames + ended.frames, exitStatus: ended.exitStatus)
    }

    /// The machine ended without a STOP: STATE_CHANGED to `stopped` after the phase event (INSTALL_MESSAGES.md 3).
    private func windowsRunEnded(_ exit: WindowsRunExit) -> LifecycleOutput {
        let run = installRun
        installRun = nil
        _ = windows?.stopRun() // the child is over; this only releases the channels and the link
        try? runner.stop()
        var frames: [ControlV2Frame] = []
        if exit.nvmeFlushFailed {
            if let run, run.mode == .unattended, !run.completedSent {
                frames.append(phaseFrame(.failed, attempt: run.attempt, restarts: run.restarts, reason: .runnerExited, requestID: 0))
            }
            let failure = hostFailure(detail: "NVMe write cache could not be flushed")
            return LifecycleOutput(frames: frames + failure.frames, exitStatus: failure.exitStatus)
        }
        let guestShutdown = exit.exit.exitedNormally && exit.exit.code == 0
            && (exit.result?.outcome == nil || exit.result?.outcome == "guest_shutdown" || exit.result?.outcome == "sigterm")
        var reason: ControlV2Reason = guestShutdown ? .guestShutdown : .hostFailure
        if let run, run.mode == .unattended {
            if run.completedSent {
                reason = .guestShutdown
            } else if exit.result?.ok == true, exit.result?.phase == "completed" {
                frames.append(phaseFrame(.completed, attempt: run.attempt, restarts: run.restarts, flags: completionFlags(), requestID: 0))
                reason = .guestShutdown
            } else {
                let failure = exit.result?.errorCode.flatMap(InstallFailureReason.init(code:)) ?? .runnerExited
                frames.append(phaseFrame(.failed, attempt: run.attempt, restarts: run.restarts, reason: failure, requestID: 0))
                // `marker_invalid` is the guest that shut itself down without the markers (INSTALL_MESSAGES.md 6): `guest_shutdown`.
                reason = failure == .markerInvalid ? .guestShutdown : .hostFailure
            }
        }
        // The manual mode and the installed system: no phase event, the phase stays as it is.
        frames += transition(to: .stopped, reason: reason, requestID: 0)
        return LifecycleOutput(frames: frames)
    }
}
