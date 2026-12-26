import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// VMHost side of profile 128 `windows-x64` (docs/decisions/ADR-0034-windows-install-from-iso-route.md, protocols/control/INSTALL_MESSAGES.md,
// protocols/control/EXECUTOR_CHANNELS_V1.md). The machine is a CHILD PROCESS, `od-runner windows-install ...` (docs/specs/CLI.md 9.3), in
// the way `LinuxDirectRunner` runs `od-runner linux-direct`; the CPU, the devices and the state of the installation stay in Rust.
// Nothing here decides what the installation state is or what `START` does about it: `status`, `prepare`, `run` and `finish` of the child do
// (`status --boot-media 0|1` carries the decision of `od_install::start::decide_start` and the verdict on the target), and the lines they print
// on stdout are the only source. VMHost reads the target disk and `state.json` never; it executes the answer (REVIEW-vmhost A7, item 4).
//
// The child is started with an explicit list of inherited descriptors:
//
//   subcommand | 3 ISO (ro) | 4 lock of the bundle | 5 password pipe | 6 input pipe (reading end) | 7 frame shared memory
//   prepare    |     yes    |         yes          | only an account |            -              |        -
//   run        |      -     |         yes          |        -        |            yes            |       yes
//   finish     |      -     |         yes          |        -        |            -              |        -
//   status     |      -     |          -           |        -        |            -              |        -
//
// `WindowsInstallControlling` is what `Lifecycle` needs; `ConnectionRunner` (ProfileRouter.swift) is what the I/O loop needs. The same
// object serves both, and the unit tests replace the first one with a fake.

// MARK: what the child says

/// The installation state as `status` prints it. `phase` follows the file: unattended `installing` with a lock that VMHost itself
/// holds is a trace of a dead owner, and `Lifecycle` reads it so (the helper cannot tell the holder from a foreign process).
struct WindowsInstallStatus: Equatable {
    var phase: InstallPhase
    var mode: InstallMode?
    var attempt: UInt32
    var restarts: UInt32
    var failureReason: InstallFailureReason?
    var completionSource: String?
    /// The answer of `status --boot-media 0|1` to "what does START do" (`od_install::start::decide_start`); nil when the helper was not
    /// asked or did not answer. VMHost executes it and has no table of its own.
    var start: WindowsStartDecision?
    /// `target_pristine` of the same answer (informational: VMHost never looks at the disk).
    var targetPristine: Bool?
    /// `error.code` and `error.message` of the line, when the helper put an `error` into its `status` (state or target undeterminable).
    var errorCode: String?
    var errorMessage: String?
    init(phase: InstallPhase, mode: InstallMode? = nil, attempt: UInt32 = 0, restarts: UInt32 = 0,
         failureReason: InstallFailureReason? = nil, completionSource: String? = nil, start: WindowsStartDecision? = nil,
         targetPristine: Bool? = nil, errorCode: String? = nil, errorMessage: String? = nil) {
        self.errorCode = errorCode
        self.errorMessage = errorMessage
        self.start = start
        self.targetPristine = targetPristine
        self.phase = phase
        self.mode = mode
        self.attempt = attempt
        self.restarts = restarts
        self.failureReason = failureReason
        self.completionSource = completionSource
    }
}

/// The decision of `START` as `status --boot-media` prints it: `"start": {"action", "aux0", "clear_install_dir", "drop_boot_media"}` (a bare
/// string is the action alone). The actions are the variants of `od_install::start::StartDecision`.
struct WindowsStartDecision: Equatable {
    enum Action: String {
        case install
        case resumeInstall = "resume_install"
        case installed
        case notPrepared = "not_prepared"
    }
    var action: Action
    /// `NotPrepared`: the phase number (3 or 5) or 0.
    var aux0: UInt64 = 0
    /// The child clears `install/` itself; kept for the diagnostics.
    var clearInstallDir = false
    /// The client is to drop `boot_media` from `config.plist` (cosmetics, not a condition of the start).
    var dropBootMedia = false

    init(action: Action, aux0: UInt64 = 0, clearInstallDir: Bool = false, dropBootMedia: Bool = false) {
        self.action = action
        self.aux0 = aux0
        self.clearInstallDir = clearInstallDir
        self.dropBootMedia = dropBootMedia
    }
}

/// `{"event":"result", ...}` of CLI.md 9.3 (last line of every subcommand but `status`).
struct WindowsHelperResult: Equatable {
    var ok: Bool
    /// Name of the phase after the operation (`prepared`, `completed`, ...), nil when the line has none.
    var phase: String?
    var exitCode: Int?
    /// `run` of the manual mode: `guest_shutdown`, `sigterm`, `budget_exhausted`, `reset_limit_exhausted`, `runner_error`.
    var outcome: String?
    var errorCode: String?
    /// `finish`: `no_gpt`, `no_esp`, `esp_unreadable`, `no_bootmgfw`, `no_bcd`.
    var errorCheck: String?
    var errorMessage: String?
    /// `attempt` of the result line, when the helper prints it (an attempt is at least 1).
    var attempt: UInt32?
    /// `error.phase` of `install_exists`: the number or the name of the phase that stopped the operation (3 installing, 4 completed, 5 failed).
    var errorPhase: InstallPhase?
    /// `insufficient_space`: `error.required` and `error.available`, bytes.
    var errorRequired: UInt64?
    var errorAvailable: UInt64?

    init(ok: Bool, phase: String? = nil, exitCode: Int? = nil, outcome: String? = nil, errorCode: String? = nil,
         errorCheck: String? = nil, errorMessage: String? = nil, attempt: UInt32? = nil, errorPhase: InstallPhase? = nil,
         errorRequired: UInt64? = nil, errorAvailable: UInt64? = nil) {
        self.attempt = attempt
        self.errorPhase = errorPhase
        self.errorRequired = errorRequired
        self.errorAvailable = errorAvailable
        self.ok = ok
        self.phase = phase
        self.exitCode = exitCode
        self.outcome = outcome
        self.errorCode = errorCode
        self.errorCheck = errorCheck
        self.errorMessage = errorMessage
    }
}

enum WindowsHelperEvent: Equatable {
    case phase(phase: InstallPhase, step: UInt32, attempt: UInt32, restarts: UInt32)
    case progress(step: UInt32, completed: UInt64, total: UInt64)
    case result(WindowsHelperResult)
}

/// Parsing of the JSON lines. Names and numbers are both accepted for `phase` and `step` (CLI.md 9.3 does not fix the form).
enum WindowsHelperProtocol {
    static let stepNames = ["reading_iso", "converting_media", "verifying_media", "payload_disk", "nvram", "finalizing"]

    static func phase(_ value: Any?) -> InstallPhase? {
        if let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() { return InstallPhase(rawValue: number.uint32Value) }
        switch value as? String {
        case "none"?: return .absent
        case "preparing"?: return .preparing
        case "prepared"?: return .prepared
        case "installing"?: return .installing
        case "completed"?: return .completed
        case "failed"?: return .failed
        default: return nil
        }
    }

    static func step(_ value: Any?) -> UInt32 {
        if let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() { return number.uint32Value }
        if let name = value as? String, let index = stepNames.firstIndex(of: name) { return UInt32(index + 1) }
        return 0
    }

    private static func unsigned(_ value: Any?) -> UInt64 {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID(), number.int64Value >= 0 else { return 0 }
        return UInt64(number.int64Value)
    }

    static func result(_ object: [String: Any]) -> WindowsHelperResult {
        let error = object["error"] as? [String: Any]
        var exitCode: Int?
        if let number = object["exit_code"] as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() { exitCode = number.intValue }
        func number(_ value: Any?) -> UInt64? {
            guard let value = value as? NSNumber, CFGetTypeID(value) != CFBooleanGetTypeID(), value.int64Value >= 0 else { return nil }
            return UInt64(value.int64Value)
        }
        let attempt = number(object["attempt"]).flatMap { $0 >= 1 && $0 <= UInt64(UInt32.max) ? UInt32($0) : nil }
        return WindowsHelperResult(
            ok: (object["ok"] as? Bool) ?? false, phase: object["phase"] as? String, exitCode: exitCode,
            outcome: object["outcome"] as? String, errorCode: error?["code"] as? String,
            errorCheck: error?["check"] as? String, errorMessage: error?["message"] as? String, attempt: attempt,
            errorPhase: error?["phase"].flatMap { phase($0) }, errorRequired: number(error?["required"]),
            errorAvailable: number(error?["available"]))
    }

    static func event(_ object: [String: Any]) -> WindowsHelperEvent? {
        switch object["event"] as? String {
        case "phase"?:
            guard let phase = phase(object["phase"]) else { return nil }
            return .phase(phase: phase, step: step(object["step"]), attempt: UInt32(truncatingIfNeeded: unsigned(object["attempt"])),
                          restarts: UInt32(truncatingIfNeeded: unsigned(object["restarts"])))
        case "progress"?:
            return .progress(step: step(object["step"]), completed: unsigned(object["completed"]), total: unsigned(object["total"]))
        case "result"?:
            return .result(result(object))
        default:
            return nil
        }
    }

    static func status(_ object: [String: Any]) -> WindowsInstallStatus? {
        guard object["event"] as? String == "status", let phase = phase(object["phase"]) else { return nil }
        let failure = (object["failure"] as? [String: Any])?["code"] as? String
        let completion = (object["completion"] as? [String: Any])?["source"] as? String
        var start: WindowsStartDecision?
        if let text = object["start"] as? String, let action = WindowsStartDecision.Action(rawValue: text) {
            start = WindowsStartDecision(action: action)
        } else if let fields = object["start"] as? [String: Any], let text = fields["action"] as? String,
                  let action = WindowsStartDecision.Action(rawValue: text) {
            start = WindowsStartDecision(action: action, aux0: unsigned(fields["aux0"]), clearInstallDir: (fields["clear_install_dir"] as? Bool) ?? false,
                                         dropBootMedia: (fields["drop_boot_media"] as? Bool) ?? false)
        }
        let error = object["error"] as? [String: Any]
        return WindowsInstallStatus(
            phase: phase, mode: (object["mode"] as? String).flatMap(InstallMode.init(rawValue:)),
            attempt: UInt32(truncatingIfNeeded: unsigned(object["attempt"])), restarts: UInt32(truncatingIfNeeded: unsigned(object["restarts"])),
            failureReason: failure.flatMap(InstallFailureReason.init(code:)), completionSource: completion, start: start,
            targetPristine: object["target_pristine"] as? Bool,
            errorCode: error.map { ($0["code"] as? String) ?? "error" }, errorMessage: error?["message"] as? String)
    }
}

enum WindowsHelperError: Error, CustomStringConvertible, Equatable {
    /// The helper could not be started (path, `posix_spawn`, descriptors): errno.
    case spawnFailed(String, Int32)
    /// `status` printed no usable object, or did not finish in time.
    case statusUnavailable(String)
    /// `finish` printed no result or did not finish in time.
    case finishUnavailable(String)
    case alreadyRunning
    case notRunning

    var description: String {
        switch self {
        case .spawnFailed(let what, let code): return "od-runner: \(what), errno \(code)"
        case .statusUnavailable(let detail): return "od-runner status: \(detail)"
        case .finishUnavailable(let detail): return "od-runner finish: \(detail)"
        case .alreadyRunning: return "a windows-install run or prepare is already active"
        case .notRunning: return "no windows-install run is active"
        }
    }
}

struct WindowsPrepareRequest {
    var bootMediaDescriptor: Int32
    var mode: InstallMode
    var user: [UInt8]
    var password: ControlV2Secret
    /// `PREPARE_INSTALL.flags` bit 1: the user confirmed that the target is erased. Passed to the helper as `--discard-target` (CLI.md 9.3).
    var discardTarget = false
}

struct WindowsPrepareEnd {
    var result: WindowsHelperResult?
    var exit: HelperProcess.Exit
    var stderrTail: String
}

struct WindowsRunOptions {
    var memoryMiB: UInt32
    var vcpuCount: UInt16 = 2
    /// The mode of the installation that this run belongs to (nil: the installed system).
    var installMode: InstallMode?
    var natMAC: String? = nil
    var dataDisks: [String] = []
}

struct WindowsRunExit {
    var exit: HelperProcess.Exit
    var result: WindowsHelperResult?
    var stderrTail: String

    var nvmeFlushFailed: Bool {
        result?.outcome == "nvme_flush_failed" || result?.errorCode == "nvme_flush"
    }
}

/// What `Lifecycle` needs of the helper. `WindowsMachineRunner` is the real one.
protocol WindowsInstallControlling: AnyObject {
    /// The test-only opt-in `--windows-install-test-com1-completion` is set: `run` of an unattended installation gets
    /// `--completion-source com1`, and the completion is reported with `test_source`.
    var com1CompletionTest: Bool { get }
    /// `status --bundle B [--boot-media 0|1]`; with `bootMedia` the answer carries the decision of `START`. Synchronous (up to the status timeout).
    func queryStatus(bootMedia: Bool?) throws -> WindowsInstallStatus
    /// `finish`: synchronous (a read of the target and the removal of the media).
    func finishInstall() throws -> WindowsHelperResult

    func beginPrepare(_ request: WindowsPrepareRequest) throws
    var isPreparing: Bool { get }
    /// Events since the last call and, when the child is over, its end (all events are returned before the end).
    func pollPrepare() -> (events: [WindowsHelperEvent], end: WindowsPrepareEnd?)
    /// Ends the prepare child (SIGTERM, a short grace, SIGKILL); it publishes nothing (a connection teardown).
    func cancelPrepare()

    func startRun(_ options: WindowsRunOptions) throws
    var isRunActive: Bool { get }
    func pollRun() -> (events: [WindowsHelperEvent], exit: WindowsRunExit?)
    /// STOP: SIGTERM, up to the stop grace, SIGKILL. Blocks until the child is reaped; the channels are released.
    func stopRun() -> WindowsRunExit
}

extension WindowsInstallControlling {
    func queryStatus() throws -> WindowsInstallStatus { try queryStatus(bootMedia: nil) }
}

// MARK: the runner

final class WindowsMachineRunner: WindowsInstallControlling, ConnectionRunner {
    struct Configuration {
        /// Absolute path of the `od-runner` helper (next to VMHost, or `--windows-helper`).
        var helperPath: String
        /// `<bundle>` of the process (`--bundle`).
        var bundlePath: String
        /// The lock of the bundle that VMHost holds; the child inherits it as descriptor 4 (`--lock-fd 4`).
        var lockDescriptor: Int32?
        var com1Completion = false
        /// Absolute path of the firmware image that `run` gets as `--firmware` (CLI.md 9.3). The helper would look for it in
        /// `OD_FIRMWARE_IMAGE` or next to its own executable; VMHost says it explicitly. nil or a missing file: `START` is refused with
        /// `io_error` (errno ENOENT in `aux0`), the helper is not started.
        var firmwarePath: String?
        /// STOP: SIGTERM, then SIGKILL after this many seconds (INSTALL_MESSAGES.md 6: 10 s).
        var stopGraceSeconds: Double = 10
        /// Teardown of the control connection while `prepare` runs: SIGTERM, then SIGKILL after this many seconds (CONTROL_PROTOCOL_V2.md 12.2).
        /// A running machine gets SIGTERM only (REVIEW-vmhost A1): its soft stop writes NVRAM and TPM, the hard limit of 10 s is the watchdog's.
        var teardownGraceSeconds: Double = 0.5
        /// How long `status` and `finish` may take before they are abandoned.
        var statusTimeoutSeconds: Double = 15
        var finishTimeoutSeconds: Double = 120
        /// `--display-fd` of the process, the frame link to the UI.
        var displayFD: Int32?
        /// Explicit lab-only disk identity used to opt an installed-system run into the PCI display test profile.
        /// Both values must be set together; nil keeps the production runner path unchanged.
        var displayTestDiskPath: String? = nil
        var displayTestDiskSHA256: String? = nil
        var usbStorageFD: Int32?
        /// The reading of the frame memory is limited to this rate (EXECUTOR_CHANNELS_V1 section 3: 30 Hz).
        var frameIntervalNs: UInt64 = 33_000_000
        var useWatchdog = true
        /// Tests only: keep the writable frame-memory descriptor after the spawn so that a test can play the executor.
        var keepExecutorDescriptor = false
    }

    private let configuration: Configuration
    private var prepare: HelperProcess?
    private var prepareResult: WindowsHelperResult?
    private var run: RunSession?

    private final class RunSession {
        let process: HelperProcess
        /// nil for an unattended installation: the executor gets no xHCI and no input channel (it runs the vCPUs in parallel then).
        let input: ExecutorInputPipe?
        /// nil for an unattended installation: no frame memory (the window has nothing to show).
        let frames: ExecutorFrameReader?
        let secondFrames: ExecutorFrameReader?
        var result: WindowsHelperResult?
        init(process: HelperProcess, input: ExecutorInputPipe?, frames: ExecutorFrameReader?, secondFrames: ExecutorFrameReader?) {
            self.process = process
            self.input = input
            self.frames = frames
            self.secondFrames = secondFrames
        }
    }

    // Counters (also for the tests).
    private(set) var inputRecordsWritten = 0
    private(set) var inputQueueFullRetries = 0
    private(set) var inputRecordsSkipped = 0
    private var lastAbsoluteEpoch: UInt64?

    init(configuration: Configuration) {
        self.configuration = configuration
        if let displayFD = configuration.displayFD { link = .awaitingHello; self.displayFD = displayFD } else { link = .none }
    }

    var com1CompletionTest: Bool { configuration.com1Completion }

    static func siblingHelperPath() -> String? {
        guard let executable = Bundle.main.executableURL else { return nil }
        return executable.deletingLastPathComponent().appendingPathComponent("od-runner").path
    }

    /// The firmware image of the application bundle: `Contents/Resources/Firmware/firmware.bin`, seen from `Contents/Helpers/od-vmhost`
    /// (`tools/build/build_app_bundle.py --with-firmware`).
    static func bundledFirmwarePath() -> String? {
        guard let executable = Bundle.main.executableURL else { return nil }
        return executable.deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Resources/Firmware/firmware.bin").standardizedFileURL.path
    }

    static func isRegularFile(_ path: String) -> Bool {
        var info = stat()
        return stat(path, &info) == 0 && (info.st_mode & S_IFMT) == S_IFREG && access(path, R_OK) == 0
    }

    static func isExecutableFile(_ path: String) -> Bool {
        var info = stat()
        return stat(path, &info) == 0 && (info.st_mode & S_IFMT) == S_IFREG && access(path, X_OK) == 0
    }

    // MARK: spawn

    // Windows Setup A/B settings (docs/reports/STAGE_8_REPORT.md). Both supported vCPU counts use the parallel loop.
    private static let runEnvironmentDefaults = [
        "OD_WINDOWS_2P_QUANTUM": "65536",
        "OD_WINDOWS_2P_SPIN_US": "0",
        "OD_TURBO_RETAIN_UPPER_WATCHES": "1",
        "OD_TURBO_WATCH_TABLES_ALL_HIT": "1",
        "OD_TURBO_POLL_SEGMENT": "4096",
    ]

    private func baseArguments(_ verb: String) -> [String] { ["windows-install", verb, "--bundle", configuration.bundlePath] }

    private func spawn(arguments: [String], inherit: [HelperProcess.Inherit],
                       environmentDefaults: [String: String] = [:]) throws -> HelperProcess {
        guard Self.isExecutableFile(configuration.helperPath) else {
            throw WindowsHelperError.spawnFailed("od-runner is not an executable regular file", ENOENT)
        }
        do {
            return try HelperProcess.spawn(executable: configuration.helperPath, arguments: arguments, inherit: inherit,
                                           watchdog: configuration.useWatchdog, environmentDefaults: environmentDefaults)
        } catch let error as HelperProcess.SpawnError {
            throw WindowsHelperError.spawnFailed("\(error)", error.errnoValue)
        }
    }

    private var lockInherit: [HelperProcess.Inherit] {
        configuration.lockDescriptor.map { [HelperProcess.Inherit(source: $0, target: 4)] } ?? []
    }

    private var lockArguments: [String] { configuration.lockDescriptor == nil ? [] : ["--lock-fd", "4"] }

    // MARK: status and finish

    func queryStatus(bootMedia: Bool?) throws -> WindowsInstallStatus {
        let process = try spawn(arguments: baseArguments("status") + (bootMedia.map { ["--boot-media", $0 ? "1" : "0"] } ?? []), inherit: [])
        guard process.waitForExit(timeout: configuration.statusTimeoutSeconds) else {
            process.terminate(grace: 0.5)
            throw WindowsHelperError.statusUnavailable("timeout")
        }
        let exit = process.exit
        for object in process.takeEvents().reversed() {
            guard let status = WindowsHelperProtocol.status(object) else { continue }
            // A status that carries an `error`, or that ended with a code other than 0, is not an answer about the state, even with a `start`
            // in it: the helper could not determine the state or the target (`target_pristine: null`).
            if status.errorCode != nil || exit?.exitedNormally != true || exit?.code != 0 {
                let said = status.errorCode.map { " [\($0)\(status.errorMessage.map { ": " + String($0.prefix(160)) } ?? "")]" } ?? ""
                throw WindowsHelperError.statusUnavailable("exit \(exit?.code ?? -1) signal \(exit?.signal ?? 0)\(said)")
            }
            return status
        }
        throw WindowsHelperError.statusUnavailable("no status line, exit \(exit?.code ?? -1) signal \(exit?.signal ?? 0)")
    }

    func finishInstall() throws -> WindowsHelperResult {
        let process = try spawn(arguments: baseArguments("finish") + lockArguments, inherit: lockInherit)
        guard process.waitForExit(timeout: configuration.finishTimeoutSeconds) else {
            process.terminate(grace: 0.5)
            throw WindowsHelperError.finishUnavailable("timeout")
        }
        for object in process.takeEvents().reversed() {
            if case .result(let result)? = WindowsHelperProtocol.event(object) { return result }
        }
        let exit = process.exit
        throw WindowsHelperError.finishUnavailable("no result line, exit \(exit?.code ?? -1) signal \(exit?.signal ?? 0)")
    }

    // MARK: prepare

    var isPreparing: Bool { prepare != nil }

    func beginPrepare(_ request: WindowsPrepareRequest) throws {
        guard prepare == nil, run == nil else { throw WindowsHelperError.alreadyRunning }
        var arguments = baseArguments("prepare") + ["--iso-fd", "3", "--mode", request.mode.rawValue] + lockArguments
        if request.discardTarget { arguments.append("--discard-target") }
        var inherit = [HelperProcess.Inherit(source: request.bootMediaDescriptor, target: 3)] + lockInherit
        var passwordRead: Int32 = -1
        defer { if passwordRead >= 0 { Darwin.close(passwordRead) } }
        if !request.user.isEmpty {
            // The password goes through a pipe, never through argv, the environment or a file. At most 508 bytes: the pipe holds it whole.
            var fds: [Int32] = [-1, -1]
            guard pipe(&fds) == 0 else { throw WindowsHelperError.spawnFailed("pipe", errno) }
            for fd in fds { _ = fcntl(fd, F_SETFD, FD_CLOEXEC) }
            passwordRead = fds[0]
            let written: Int = request.password.withBytes { buffer in
                guard let base = buffer.baseAddress, buffer.count > 0 else { return 0 }
                return Darwin.write(fds[1], base, buffer.count)
            }
            let expected = request.password.count
            Darwin.close(fds[1])
            guard written == expected else { throw WindowsHelperError.spawnFailed("password pipe write", errno) }
            arguments += ["--user", String(decoding: request.user, as: UTF8.self), "--password-fd", "5"]
            inherit.append(HelperProcess.Inherit(source: passwordRead, target: 5))
        }
        prepare = try spawn(arguments: arguments, inherit: inherit)
    }

    func pollPrepare() -> (events: [WindowsHelperEvent], end: WindowsPrepareEnd?) {
        guard let process = prepare else { return ([], nil) }
        // Exit first, events second: the reader queues every line before it publishes the exit.
        let exit = process.exit
        var events: [WindowsHelperEvent] = []
        for object in process.takeEvents() {
            guard let event = WindowsHelperProtocol.event(object) else { continue }
            // The result line may arrive in an earlier poll than the exit: keep it until the process ends.
            if case .result(let value) = event { prepareResult = value } else { events.append(event) }
        }
        guard let exit else { return (events, nil) }
        let end = WindowsPrepareEnd(result: prepareResult, exit: exit, stderrTail: process.stderrTail)
        prepareResult = nil
        prepare = nil
        return (events, end)
    }

    func cancelPrepare() {
        guard let process = prepare else { return }
        process.terminate(grace: configuration.teardownGraceSeconds)
        prepare = nil
        prepareResult = nil
    }

    // MARK: run

    var isRunActive: Bool { run != nil }

    func startRun(_ options: WindowsRunOptions) throws {
        guard prepare == nil, run == nil else { throw WindowsHelperError.alreadyRunning }
        // The firmware image is VMHost's to name (the helper started from a copy would not find "od-firmware.bin" next to itself).
        guard let firmware = configuration.firmwarePath, Self.isRegularFile(firmware) else {
            throw WindowsHelperError.spawnFailed("the firmware image is not found", ENOENT)
        }
        // Section 3.1: the capacity is chosen for the largest mode the device can produce, not for the current one; until the device says
        // otherwise it is the whole limit of a slot (virtual memory only, pages appear as they are written).
        let slotCapacity = ExecutorFrameLayout.maxSlotCapacity
        // The input channel (and with it the xHCI of the executor) exists for a manual installation and for the installed system. An
        // unattended installation gets none (CLI.md 9.3: "xHCI, `--input-fd` and `--frame-shm-fd` are not passed": nobody types into it and
        // the frame is not shown). The execution mode (`--parallel` or not) is never passed: it is the decision of `od_install::plan` and the
        // executor's own, the same for every mode (ADR-0034).
        let wantsInput = options.installMode != .unattended
        let displayTestRequested = configuration.displayTestDiskPath != nil || configuration.displayTestDiskSHA256 != nil
        if displayTestRequested {
            guard let diskPath = configuration.displayTestDiskPath, diskPath.hasPrefix("/"), !diskPath.contains("\0"),
                  let digest = configuration.displayTestDiskSHA256,
                  digest.utf8.count == 64, digest.utf8.allSatisfy({
                      (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0)
                  }),
                  options.installMode == nil, options.vcpuCount == 2 || options.vcpuCount == 4,
                  options.dataDisks.isEmpty, configuration.usbStorageFD == nil else {
                throw WindowsHelperError.spawnFailed("invalid display-test PCI configuration", EINVAL)
            }
            _ = diskPath
        }
        let input: ExecutorInputPipe?
        let frames: ExecutorFrameReader?
        let secondFrames: ExecutorFrameReader?
        do {
            input = wantsInput ? try ExecutorInputPipe(version: 2) : nil
            frames = wantsInput ? try ExecutorFrameReader(slotCapacity: slotCapacity) : nil
            secondFrames = displayTestRequested ? try ExecutorFrameReader(slotCapacity: slotCapacity) : nil
        } catch {
            throw WindowsHelperError.spawnFailed("\(error)", EIO)
        }
        // `--stop-on-parent-exit`: the death of VMHost is the same soft stop as SIGTERM; it closes the window between the spawn of the child and
        // the start of the watchdog (the watchdog stays as the insurance with the hard limit).
        var arguments = baseArguments("run") + ["--memory-mib", String(options.memoryMiB), "--vcpus", String(options.vcpuCount),
                                                  "--stop-on-sigterm", "--stop-on-parent-exit", "--firmware", firmware] + lockArguments
        if let mac = options.natMAC { arguments += ["--nat-mac", mac] }
        if options.installMode == nil {
            for name in options.dataDisks { arguments += ["--data-disk", name] }
        }
        if wantsInput { arguments += ["--input-fd", "6", "--frame-shm-fd", "7"] }
        if displayTestRequested, let diskPath = configuration.displayTestDiskPath,
           let digest = configuration.displayTestDiskSHA256 {
            arguments += ["--display-test-pci", "--display-test-disk", diskPath, "--display-test-sha256", digest,
                          "--second-frame-shm-fd", "9"]
        }
        // The limit of guest restarts belongs to the installation modes only; the installed system runs under the executor's own policy.
        if options.installMode != nil { arguments += ["--reset-restarts", "32"] }
        // The installation writes its private prepared medium and the target: the RW medium and the target write cache took the
        // measured first phase from 3 h 13 min to 49 min 44 s (ADR-0034). The runner re-checks that `install/` is private.
        if options.installMode != nil { arguments += ["--fast-storage"] }
        // COM1 completion is the test source of an UNATTENDED installation only (INSTALL_MESSAGES.md 6): never for the manual mode,
        // never for the installed system.
        if configuration.com1Completion, options.installMode == .unattended { arguments += ["--completion-source", "com1"] }
        var inherit = lockInherit
        if wantsInput, let usb = configuration.usbStorageFD {
            arguments += ["--usb-storage-fd", "8"]
            inherit.append(HelperProcess.Inherit(source: usb, target: 8))
        }
        if let input { inherit.append(HelperProcess.Inherit(source: input.readFD, target: 6)) }
        if let frames { inherit.append(HelperProcess.Inherit(source: frames.executorFD, target: 7)) }
        if let secondFrames { inherit.append(HelperProcess.Inherit(source: secondFrames.executorFD, target: 9)) }
        let process = try spawn(arguments: arguments, inherit: inherit, environmentDefaults: Self.runEnvironmentDefaults)
        // The child holds its own copies now.
        input?.closeReadEnd()
        if !configuration.keepExecutorDescriptor { frames?.closeExecutorDescriptor() }
        if !configuration.keepExecutorDescriptor { secondFrames?.closeExecutorDescriptor() }
        run = RunSession(process: process, input: input, frames: frames, secondFrames: secondFrames)
        lastAbsoluteEpoch = nil
        shownModes = [nil, nil]
    }

    func pollRun() -> (events: [WindowsHelperEvent], exit: WindowsRunExit?) {
        guard let session = run else { return ([], nil) }
        let exit = session.process.exit
        var events: [WindowsHelperEvent] = []
        for object in session.process.takeEvents() {
            guard let event = WindowsHelperProtocol.event(object) else { continue }
            if case .result(let value) = event { session.result = value } else { events.append(event) }
        }
        guard let exit else { return (events, nil) }
        return (events, WindowsRunExit(exit: exit, result: session.result, stderrTail: session.process.stderrTail))
    }

    func stopRun() -> WindowsRunExit {
        guard let session = run else { return WindowsRunExit(exit: HelperProcess.Exit(code: -1, signal: 0), result: nil, stderrTail: "") }
        let exit = session.process.terminate(grace: configuration.stopGraceSeconds)
        for object in session.process.takeEvents() {
            if case .result(let value)? = WindowsHelperProtocol.event(object) { session.result = value }
        }
        let end = WindowsRunExit(exit: exit, result: session.result, stderrTail: session.process.stderrTail)
        releaseRun()
        return end
    }

    /// The frame memory of the current run (the tests play the executor on it); nil without a run or for an unattended installation.
    var framesForTests: ExecutorFrameReader? { run?.frames }
    var secondFramesForTests: ExecutorFrameReader? { run?.secondFrames }

    private func releaseRun() {
        run?.input?.closeWriteEnd()
        run = nil
        writers = []
        shownModes = [nil, nil]
        lastAbsoluteEpoch = nil
        pollRunning = false
    }

    // MARK: ProfileRunner (the display and input half of a run that `startRun` has begun)

    func start(profile: UInt32, screens: Int) throws {
        let wantsDisplayTest = configuration.displayTestDiskPath != nil
        guard profile == ControlV2Configure.windowsX64Profile,
              (wantsDisplayTest && screens == 2 && run?.secondFrames != nil) || (!wantsDisplayTest && screens == 1) else {
            throw FrameTransportError.hostRefusal("windows runner: profile \(profile) with \(screens) screens")
        }
        guard run != nil else { throw WindowsHelperError.notRunning }
        if configuration.displayFD != nil {
            // The writer announces the limit of the device (FRAME_TRANSPORT_V1 2.2, 4096 x 2304): every mode that the frame memory can hold
            // can be published, and a mode of the guest never closes the connection (REVIEW-vmhost A2).
            let queue = NotificationQueue()
            writers = try (0..<screens).map { screen in
                try FrameTransportWriter(maxWidth: ExecutorFrameLayout.maxWidth, maxHeight: ExecutorFrameLayout.maxHeight,
                                         screen: screen, queue: queue, protocolVersion: 4)
            }
        }
        pollRunning = true
        pollCount = 0
        framesPublished = 0
        secondFramesPublished = 0
        secondFramesDroppedByTear = 0
        odftGenerations = [0, 0]
        frameFaults = [nil, nil]
        shownModes = [nil, nil]
        oversizeTrackers = [FramesOversizeTracker(), FramesOversizeTracker()]
        writerRefusedModes = [false, false]
        nextReadNs = 0
    }

    func pause() throws { throw ProfileUnsupportedError(operation: "pause of the windows-x64 machine") }
    func resume(reason: ControlV2Reason) throws { throw ProfileUnsupportedError(operation: "resume of the windows-x64 machine") }

    func stop() throws {
        if run != nil { _ = stopRun() }
        pollRunning = false
        writers = []
        closeLink()
    }

    /// The connection ends or breaks: nothing may stay running (v2 12.2). `prepare` gets SIGTERM, 500 ms, SIGKILL. A running machine gets
    /// SIGTERM and nothing else (REVIEW-vmhost A1): the executor stops softly (NVRAM, TPM, the report), and the hard limit of 10 s belongs to
    /// the watchdog, which sends SIGTERM once more and SIGKILL when VMHost has exited and the child still lives. The child is not waited for:
    /// the reader thread reaps it, and the lock of the bundle stays with it (an inherited descriptor) until it is gone.
    func teardown() {
        cancelPrepare()
        if let session = run {
            session.process.send(signal: SIGTERM)
            releaseRun()
        }
        pollRunning = false
        writers = []
        closeLink()
    }

    // MARK: frames

    private enum Link { case none, awaitingHello, streaming, closed }
    private var link: Link
    private var displayFD: Int32?
    private var helloBuffer: [UInt8] = []
    private var frameProtocolVersion: UInt16 = 3
    private var modeRequestBuffer: [UInt8] = []
    private var pendingModeRequest: [UInt8]?
    private var writers: [FrameTransportWriter] = []
    private var pollRunning = false
    private var nextReadNs: UInt64 = 0
    /// ODFT generations are scoped to a screen; each FrameTransportWriter validates its own sequence.
    private var odftGenerations: [UInt64] = [0, 0]
    private var frameFaults: [String?] = [nil, nil]
    /// The mode of the last accepted slot, in the numbers of the published epoch (EXECUTOR_CHANNELS_V1 section 4).
    private var shownModes: [InputDisplayMode?] = [nil, nil]
    private(set) var isPolling: Bool {
        get { pollRunning }
        set { pollRunning = newValue }
    }
    private(set) var pollCount: UInt64 = 0
    private(set) var framesPublished: UInt64 = 0
    private(set) var secondFramesPublished: UInt64 = 0
    private(set) var secondFramesDroppedByTear: UInt64 = 0
    /// Counters of the reader (tests, diagnostics).
    private(set) var framesSkippedByRateLimit: UInt64 = 0
    private(set) var framesDroppedByTear: UInt64 = 0

    var framesFaultDescription: String? { frameFaults[0] }
    var secondFramesFaultDescription: String? { frameFaults[1] }
    /// The last `frames_oversize` of the executor that the runner saw (0 in the normal case).
    private var oversizeTrackers = [FramesOversizeTracker(), FramesOversizeTracker()]
    /// A frame that the ODFT writer could not take (a refusal of the writer, not an error of the link): the same mark as `frames_oversize`,
    /// lifted by the next accepted publication. The connection stays open.
    private var writerRefusedModes = [false, false]
    /// "The screen mode is not supported" (EXECUTOR_CHANNELS_V1 3.3): the counter of the executor grew since the last accepted publication, or
    /// the frame link could not take the mode. The window shows "no signal" (a MODE without a frame) with the text of the guest screen.
    var screenModeUnsupported: Bool { screenModeUnsupported(screen: 0) }
    func screenModeUnsupported(screen: Int) -> Bool {
        guard oversizeTrackers.indices.contains(screen) else { return false }
        return oversizeTrackers[screen].screenModeUnsupported || writerRefusedModes[screen]
    }

    private static func nowNs() -> UInt64 { DispatchTime.now().uptimeNanoseconds }

    func pollOnce() throws {
        guard pollRunning, let session = run else { return }
        pollCount += 1
        flushPendingModeRequest(session)
        let now = Self.nowNs()
        if now < nextReadNs { framesSkippedByRateLimit += 1; return }
        nextReadNs = now + configuration.frameIntervalNs
        for (screen, frames) in [session.frames, session.secondFrames].enumerated() {
            guard let frames, frameFaults[screen] == nil else { continue }
            try pollScreen(screen: screen, frames: frames, writer: writers.indices.contains(screen) ? writers[screen] : nil)
            if link == .closed { return }
        }
    }

    private func pollScreen(screen: Int, frames: ExecutorFrameReader, writer: FrameTransportWriter?) throws {
        let wasUnsupported = oversizeTrackers[screen].screenModeUnsupported
        oversizeTrackers[screen].observe(frames.framesOversize)
        if oversizeTrackers[screen].screenModeUnsupported != wasUnsupported {
            fputs("od-vmhost: windows runner: screen \(screen) mode not supported (frames_oversize \(oversizeTrackers[screen].seen))\n", stderr)
        }
        switch frames.poll() {
        case .none:
            break
        case .fault(let reason):
            // The executor broke the contract: no frame is read any more, the machine keeps running (REVIEW-vmhost A2). The state of the window is
            // "no signal" (an inactive MODE with the next count), and the cause is in the log. The process is controlled by the lifecycle.
            frameFaults[screen] = reason
            fputs("od-vmhost: windows runner: screen \(screen) frame memory fault: \(reason)\n", stderr)
            if writer != nil { showNoSignal(screen: screen, count: nil) }
        case .slot(let slot, let index):
            oversizeTrackers[screen].publicationAccepted()
            shownModes[screen] = slot.active ? InputDisplayMode(modeChangeCount: slot.epoch, width: slot.width, height: slot.height) : nil
            guard link == .streaming, let displayFD, let writer else { return }
            do {
                try publish(slot: slot, index: index, frames: frames, writer: writer, screen: screen)
                try writer.flush(fd: displayFD)
            } catch FrameTransportError.hostRefusal(let what) {
                // The writer cannot announce or publish this mode (FRAME_TRANSPORT_V1 6.3): not an error of the link. The frame is not published,
                // the connection stays open and the window says "no signal" until a mode that fits comes.
                if !writerRefusedModes[screen] { fputs("od-vmhost: windows runner: screen \(screen) mode not supported by the frame link: \(what)\n", stderr) }
                writerRefusedModes[screen] = true
                showNoSignal(screen: screen, count: slot.epoch)
            } catch {
                fputs("od-vmhost: windows runner: frame link closed: \(error)\n", stderr)
                closeLink()
            }
        }
    }

    /// Queues an inactive MODE (the window's "no signal") when the link streams. `count` nil: one above the last announced count (a fault of the
    /// executor, whose epochs cannot be trusted any more); a count that does not grow is not announced.
    private func showNoSignal(screen: Int, count: UInt64?) {
        guard link == .streaming, let displayFD, writers.indices.contains(screen) else { return }
        let writer = writers[screen]
        let next = count ?? writer.queuedMode + 1
        guard next > writer.queuedMode else { return }
        do {
            try writer.queueMode(count: next, active: false, width: 0, height: 0, stride: 0, format: 0)
            try writer.flush(fd: displayFD)
        } catch {
            fputs("od-vmhost: windows runner: frame link closed: \(error)\n", stderr)
            closeLink()
        }
    }

    private func publish(slot: ExecutorFrameSlot, index: Int, frames: ExecutorFrameReader, writer: FrameTransportWriter,
                         screen: Int) throws {
        if !slot.active {
            // A MODE must grow its count (FRAME_TRANSPORT_V1 3.4): a slot without signal that keeps the epoch is not a new MODE.
            if slot.epoch > writer.queuedMode {
                try writer.queueMode(count: slot.epoch, active: false, width: 0, height: 0, stride: 0, format: 0)
            }
            return
        }
        let generation = odftGenerations[screen] + 1
        var mode = od_display_mode()
        mode.abi_version = vmhost_display_abi_version_v1()
        mode.struct_size = UInt32(OD_DISPLAY_MODE_SIZE_V1)
        mode.width = slot.width
        mode.height = slot.height
        mode.stride = slot.stride
        mode.format = ExecutorFrameLayout.pixelFormatBGRX8888
        mode.flags = vmhost_display_mode_flag_active()
        mode.generation = generation
        mode.mode_change_count = slot.epoch
        let published = try writer.publishFrame(mode: mode) { destination, length, info in
            guard frames.copyPixels(slotIndex: index, slot: slot, into: destination, length: length) else {
                return OD_DISPLAY_STATUS_NO_FRAME.rawValue
            }
            info.width = slot.width
            info.height = slot.height
            info.stride = slot.stride
            info.format = ExecutorFrameLayout.pixelFormatBGRX8888
            info.generation = generation
            info.mode_change_count = slot.epoch
            return OD_DISPLAY_STATUS_OK.rawValue
        }
        if published {
            odftGenerations[screen] = generation
            writerRefusedModes[screen] = false
            if screen == 0 { framesPublished += 1 } else { secondFramesPublished += 1 }
        } else {
            if screen == 0 { framesDroppedByTear += 1 } else { secondFramesDroppedByTear += 1 }
        }
    }

    // MARK: frame link (the ODFT socket)

    var displayPollEvents: Int16 {
        guard let _ = displayFD, run != nil else { return 0 }
        switch link {
        case .none, .closed: return 0
        case .awaitingHello: return Int16(POLLIN)
        case .streaming: return Int16(POLLIN) | (writers.contains(where: \.hasPendingOutput) ? Int16(POLLOUT) : 0)
        }
    }

    var displayDescriptor: Int32? { link == .none || link == .closed ? nil : displayFD }

    func serviceDisplay(revents: Int16) {
        guard let displayFD, revents != 0 else { return }
        switch link {
        case .none, .closed: return
        case .awaitingHello:
            readHello(fd: displayFD)
        case .streaming:
            if revents & Int16(POLLIN) != 0 {
                if frameProtocolVersion == 3 {
                    var byte: UInt8 = 0
                    let count = Darwin.recv(displayFD, &byte, 1, Int32(MSG_DONTWAIT))
                    if count > 0 {
                        fputs("od-vmhost: windows runner: frame link closed: bytes from the reader after HELLO\n", stderr)
                        closeLink()
                        return
                    }
                    if count == 0 { return closeLink() }
                    if errno != EAGAIN, errno != EWOULDBLOCK, errno != EINTR { return closeLink() }
                } else if !readModeRequests(fd: displayFD) {
                    return
                }
            } else if revents & Int16(POLLERR | POLLNVAL | POLLHUP) != 0 {
                return closeLink()
            }
            if revents & Int16(POLLOUT) != 0 {
                do { for writer in writers { try writer.flush(fd: displayFD) } } catch { closeLink() }
            }
        }
    }

    private func readHello(fd: Int32) {
        var buffer = [UInt8](repeating: 0, count: 16 - helloBuffer.count)
        let count = buffer.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
        if count == 0 { return closeLink() }
        if count < 0 {
            if errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR { return }
            return closeLink()
        }
        helloBuffer.append(contentsOf: buffer[..<count])
        guard helloBuffer.count == 16 else { return }
        let hello = helloBuffer
        helloBuffer = []
        guard Array(hello[0..<4]) == Array("ODFT".utf8) else { return closeLink() }
        let version = hello.readLE(UInt16.self, at: 4)
        // Existing viewers remain on v3. V4 is available only with the interactive ODEI v2 pipe.
        guard version == 3 || (version == 4 && run?.input?.version == 2) else {
            var reply = Array("ODFT".utf8)
            reply += [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            _ = reply.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            return closeLink()
        }
        guard hello.readLE(UInt16.self, at: 6) == 1, hello.readLE(UInt32.self, at: 8) == 0,
              hello.readLE(UInt32.self, at: 12) == 0, !writers.isEmpty, let session = run else { return closeLink() }
        do {
            frameProtocolVersion = version
            for writer in writers { try writer.selectProtocolVersion(version) }
            for writer in writers { try writer.sendAnnounce(on: fd, screenCount: writers.count) }
            // The first MODE: the mode that the executor shows now, or "no signal". The slot of this mode is read again, so the
            // viewer gets a picture even when the executor publishes nothing new.
            for (screen, writer) in writers.enumerated() {
                if frameFaults[screen] == nil, !writerRefusedModes[screen], let mode = shownModes[screen] {
                    try writer.queueMode(count: mode.modeChangeCount, active: true, width: mode.width, height: mode.height,
                                         stride: mode.width * 4, format: ExecutorFrameLayout.pixelFormatBGRX8888)
                } else {
                    try writer.queueMode(count: 0, active: false, width: 0, height: 0, stride: 0, format: 0)
                }
            }
            session.frames?.rewind()
            session.secondFrames?.rewind()
            nextReadNs = 0
            link = .streaming
            for writer in writers { try writer.flush(fd: fd) }
        } catch {
            fputs("od-vmhost: windows runner: frame link closed: \(error)\n", stderr)
            closeLink()
        }
    }

    private func closeLink() {
        if let displayFD, link != .closed, link != .none { Darwin.close(displayFD) }
        if link != .none { link = .closed }
        modeRequestBuffer.removeAll(keepingCapacity: false)
        pendingModeRequest = nil
    }

    /// Reads a bounded number of fixed v4 records so a chatty viewer cannot starve frame output or the runner loop.
    private func readModeRequests(fd: Int32) -> Bool {
        for _ in 0..<16 {
            var chunk = [UInt8](repeating: 0, count: 16 - modeRequestBuffer.count)
            let count = chunk.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
            if count == 0 {
                if !modeRequestBuffer.isEmpty { fputs("od-vmhost: windows runner: truncated ODMR record\n", stderr) }
                closeLink()
                return false
            }
            if count < 0 {
                if errno == EINTR { continue }
                if errno == EAGAIN || errno == EWOULDBLOCK { return true }
                closeLink()
                return false
            }
            modeRequestBuffer.append(contentsOf: chunk[..<count])
            guard modeRequestBuffer.count == 16 else { continue }
            let bytes = modeRequestBuffer
            modeRequestBuffer.removeAll(keepingCapacity: true)
            guard let request = DisplayModeRequest(bytes: bytes) else {
                fputs("od-vmhost: windows runner: invalid ODMR record\n", stderr)
                closeLink()
                return false
            }
            pendingModeRequest = ExecutorInputPipe.displayModeRecord(request)
        }
        return true
    }

    // MARK: input

    func currentInputMode() -> InputDisplayMode? { shownModes[0] }

    /// A run owns the input route even without a pipe: an unattended installation gets no channel to the executor, and the records that arrive
    /// are taken and thrown away with a counter (`GUEST_DELIVERY = 1` for profile 128 in every mode, INSTALL_MESSAGES.md 7).
    var hasInputOwner: Bool { run != nil }
    var pauseOwnerInputDrain: Bool { false }

    func submitOwnerInput(_ record: InputRecord, mode: InputDisplayMode?) -> InputHostChannel.OwnerDisposition {
        guard let session = run else { return .discard }
        guard let input = session.input else {
            inputRecordsDiscardedUnattended += 1
            return .discard
        }
        switch InputEventEncoderV1.encode(record, lastAbsoluteEpoch: lastAbsoluteEpoch, currentEpoch: mode?.modeChangeCount) {
        case .skip:
            inputRecordsSkipped += 1
            return .discard
        case .record(let bytes, _):
            switch input.write(record: bytes) {
            case .written:
                inputRecordsWritten += 1
                lastAbsoluteEpoch = InputEventEncoderV1.lastAbsoluteEpoch(
                    afterAccepting: record, currentEpoch: mode?.modeChangeCount, previous: lastAbsoluteEpoch)
                return .accepted
            case .wouldBlock:
                // The same head record is offered again later; the order and the content do not change.
                inputQueueFullRetries += 1
                return .retry
            case .closed, .failed:
                // The executor is gone or the pipe is broken: the channel is over, the end of the process is the child's business.
                return .discard
            }
        }
    }

    /// The pipe has no safe point to run: it stays usable while it is not dead.
    func serviceOwnerSafePoint() -> Bool {
        guard let session = run else { return false }
        flushPendingModeRequest(session)
        return session.input.map { !$0.isDead } ?? true
    }

    private func flushPendingModeRequest(_ session: RunSession) {
        if let pendingModeRequest, let input = session.input {
            switch input.write(record: pendingModeRequest) {
            case .written: self.pendingModeRequest = nil
            case .wouldBlock: break
            case .closed, .failed: self.pendingModeRequest = nil
            }
        }
    }
    /// Records of ODIT that an unattended run (no input channel to the executor) threw away.
    private(set) var inputRecordsDiscardedUnattended: UInt64 = 0
}

