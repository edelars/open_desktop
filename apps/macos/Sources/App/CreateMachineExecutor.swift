import Combine
import Darwin
import Foundation
import ODShared
import ODLocalization

// Execution of the plan of the "Create machine" wizard (S11-08b, docs/specs/VM_BUNDLE.md 5.1, docs/plans/STAGE_11.md section 7).
// No UI framework: the wizard window only shows `phase`; the order of the steps and the rollback are tested without windows. Main queue
// only (the client delivers its events and answers on `.main`).
//
// Order of VM_BUNDLE 5.1 (`config.plist` is the LAST file, so a bundle without it is not a machine):
//  1. `mkdir <name>.odvm` (0700); an existing name is an error, an existing directory is never touched;
//  2. the directories `disks/ logs/ firmware/ tpm/ snapshots/`, then the file `lock`, taken by `BundleWriterLock` (2.1);
//  3. a machine with a disk: the descriptor of `lock` is CLOSED, `od-vmhost --control-v2 --bundle <path>` starts (it takes the lock
//     itself), `CONFIGURE` WITHOUT `disks`, `PREPARE_DISK disk0.img`, `STOP`, the process exits. A machine without a disk starts no VMHost;
//  3a. profile `windows-x64` (ADR-0034, INSTALL_MESSAGES.md): `CONFIGURE` WITH `disks=[system.raw]` and `boot_media`, `ATTACH_RESOURCE(boot_media)`
//      (the descriptor of the ISO, read only), `PREPARE_DISK system.raw`, `PREPARE_INSTALL` (progress and `INSTALL_PHASE` until the answer),
//      then `STOP`. The password goes only in that frame and is wiped as soon as it is sent. If `config.plist` is never written, the
//      rollback removes `install/` as a whole (the medium holds the password) with `firmware/nvram.bin` and `tpm/state.bin`.
//  4. `config.plist` with `disks`: the lock is taken again (inside `BundleConfigStore.write`, `.create`), the file is written atomically.
//
// Rollback (VM_BUNDLE 5.1 "Откат"): only what THIS run created before the lock (the directories of steps 1-2), by `rmdir` (an object that
// is not empty stays), and only when the lock is taken by this process again; if it cannot be taken (`busy`, `lock_changed`, `invalid`)
// nothing is deleted at all. The rollback NEVER deletes `lock` and the disk image, so the bundle directory itself stays while they are in
// it: the user removes it in Finder. A `busy` at step 4 is "повторите" (`retryWriteConfig`): every created file stays. Nothing is
// deleted without the confirmation of the user: `rollback()` is called by the window after its dialog. The default directory (the parent
// of the bundle) is created when it is missing and is not part of the rollback: it is the library root, not a part of the machine.

/// The part of `ControlClientV2` that the creation session uses. The tests put a fake in its place.
protocol CreationSession: AnyObject {
    func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion)
    func requestPrepareDisk(_ prepare: ControlV2PrepareDisk, completion: @escaping ControlClientV2.Completion)
    /// Profile 128: the descriptor of the ISO (taken over: closed by the session after the send).
    func requestAttachBootMedia(descriptor: Int32, completion: @escaping ControlClientV2.Completion)
    func requestPrepareInstall(_ request: ControlV2PrepareInstall, completion: @escaping ControlClientV2.Completion)
    /// Profile 128, manual mode: `FINISH_INSTALL` (valid in `stopped`).
    func requestFinishInstall(completion: @escaping ControlClientV2.Completion)
    func requestStop(completion: @escaping ControlClientV2.Completion)
    func terminateSession()
}

extension ControlClientV2: CreationSession {
    func requestPrepareDisk(_ prepare: ControlV2PrepareDisk, completion: @escaping Completion) {
        send(.prepareDisk(prepare), completion: completion)
    }
    func requestAttachBootMedia(descriptor: Int32, completion: @escaping Completion) {
        attachResource(role: .bootMedia, descriptor: descriptor, completion: completion)
    }
    func requestPrepareInstall(_ request: ControlV2PrepareInstall, completion: @escaping Completion) {
        prepareInstall(request, completion: completion)
    }
    func requestFinishInstall(completion: @escaping Completion) { finishInstall(completion: completion) }
}

typealias CreationLauncher = (ControlClientLaunch, @escaping ControlClientV2.EventHandler) throws -> CreationSession

let defaultCreationLauncher: CreationLauncher = { launch, handler in
    try ControlClientV2.launch(launch, deliveryQueue: .main, eventHandler: handler)
}

/// A failure for the screen: the words come from `ErrorCatalog` through `ErrorPresentation` (S11-09).
struct CreateMachineFailure: Equatable {
    enum Step: Equatable { case preparation, directories, lock, hostStart, configure, attachMedia, prepareDisk, prepareInstall, finishInstall, stop, writeConfig }

    var step: Step
    /// "Не удалось создать машину: <title of the entry>."
    var headline: String
    /// The explanation and the action of the catalog entry.
    var hint: String
    var details: String?
    /// `busy` at step 4: the files stay and the user repeats the write (`retryWriteConfig`).
    var canRetry: Bool
    /// Whether anything of this run may be offered for deletion: directories this run created, a lock that is not lost.
    var canRollback: Bool

    init(step: Step, presentation: ErrorPresentation, canRetry: Bool = false, canRollback: Bool = false, extraDetails: [String] = []) {
        self.step = step
        headline = AppLocalization.format(
            "create.failure-headline", defaultValue: "Could not create machine: %@.", arguments: [presentation.fragment])
        hint = presentation.message
        details = ([presentation.details] + extraDetails.map { Optional($0) }).compactMap { $0 }.joined(separator: "\n")
        if details?.isEmpty == true { details = nil }
        self.canRetry = canRetry
        self.canRollback = canRollback
    }
}

/// What the rollback did, for the window and the tests. Paths are relative to the default directory's bundle name.
enum CreateMachineRollbackOutcome: Equatable {
    /// Nothing to offer: no failure, nothing created, a retry is the way, or the rollback was done already.
    case notAllowed
    /// The lock could not be taken again by this process: nothing was deleted (VM_BUNDLE 5.1).
    case refused(lock: BundleWriterLockFailure)
    /// `removed`: the empty directories deleted; `remaining`: what is left in the bundle directory (never deleted by the application).
    case done(removed: [String], remaining: [String])
}

/// Local wizard policy, not a wire timeout or a storage performance promise.
struct CreationDeadlinePolicy {
    var ready: TimeInterval = 15
    var configure: TimeInterval = 10
    var prepareDisk: TimeInterval = 120
    var attachMedia: TimeInterval = 10
    /// `FINISH_INSTALL` reads the partition table and two files of the target: seconds. A hypothesis until measured.
    var finishInstall: TimeInterval = 60
    /// `PREPARE_INSTALL`: silence of the VMHost (no `PROGRESS` and no `INSTALL_PHASE`) after which it is taken as hung. The VMHost repeats the
    /// last event by its own timer at least every 10 s (INSTALL_MESSAGES.md 2, "Живость"); the number is a hypothesis until measured.
    var installSilence: TimeInterval = 120
    var stop: TimeInterval = 5
    var exit: TimeInterval = 5
    var reap: TimeInterval = 5
}

typealias CreationDeadlineSchedule = (TimeInterval, @escaping () -> Void) -> Void

final class CreateMachineExecutor: ObservableObject {
    enum Stage: Equatable { case directories, startingHost, configuring, attachingMedia, preparingDisk, preparingInstall, finishingInstall, stopping, writingConfig }

    enum Phase: Equatable {
        case idle
        case running(Stage)
        case succeeded
        case failed(CreateMachineFailure)
    }

    /// `ControlV2Kind.prepareDisk` as the `request_kind` of `PROGRESS`.
    private static let prepareDiskKind = UInt32(ControlV2Kind.prepareDisk.rawValue)
    private static let prepareInstallKind = UInt32(ControlV2Kind.prepareInstall.rawValue)
    /// Names of the directories of VM_BUNDLE 5.1 step 2, in the order of creation.
    static let subdirectories = ["disks", "logs", "firmware", "tpm", "snapshots"]

    let plan: CreateMachinePlan
    let vmhost: VMHostLocation

    @Published private(set) var phase: Phase = .idle
    /// `PROGRESS` of `PREPARE_DISK`: completed and total bytes; nil before the first event.
    @Published private(set) var progress: (completed: UInt64, total: UInt64)?
    /// The last `INSTALL_PHASE` of `PREPARE_INSTALL` (the step of the preparation); nil before the first event and for other profiles.
    @Published private(set) var installPhase: ControlV2InstallPhase?
    @Published private(set) var rollbackOutcome: CreateMachineRollbackOutcome?

    /// The directories this run created, in order of creation (before the lock). The only objects the rollback may remove.
    private(set) var createdDirectories: [URL] = []
    /// The file `lock` was created by this run (it is never deleted).
    private(set) var lockCreated = false

    private let launcher: CreationLauncher
    /// Free bytes of the volume of the bundle (S11-12); the tests replace it. `nil` is "not known": the check passes.
    private let availableSpace: (URL) -> UInt64?
    private let thresholds: DiskSpaceThresholds
    private var lock: BundleWriterLock?
    private var session: CreationSession?
    private var pendingFailure: CreateMachineFailure?
    private var stopAcknowledged = false
    private var started = false
    private enum Wait: Equatable { case ready, configure, attachMedia, prepareDisk, prepareInstall, finishInstall, stop, exit, reap }
    private struct Deadline { let wait: Wait; let expires: UInt64; let generation: UInt64 }
    private let deadlinePolicy: CreationDeadlinePolicy
    private let now: () -> UInt64
    private let schedule: CreationDeadlineSchedule
    private var deadline: Deadline?
    private var deadlineGeneration: UInt64 = 0
    private var terminating = false

    init(
        plan: CreateMachinePlan, vmhost: VMHostLocation, launcher: @escaping CreationLauncher = defaultCreationLauncher,
        availableSpace: @escaping (URL) -> UInt64? = CreateMachineModel.volumeAvailableBytes(at:),
        thresholds: DiskSpaceThresholds = .hypothesis,
        deadlinePolicy: CreationDeadlinePolicy = CreationDeadlinePolicy(),
        now: @escaping () -> UInt64 = { DispatchTime.now().uptimeNanoseconds },
        schedule: @escaping CreationDeadlineSchedule = { delay, action in DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: action) }
    ) {
        self.plan = plan
        self.vmhost = vmhost
        self.launcher = launcher
        self.availableSpace = availableSpace
        self.thresholds = thresholds
        self.deadlinePolicy = deadlinePolicy; self.now = now; self.schedule = schedule
    }

    private func arm(_ wait: Wait, seconds: TimeInterval) {
        deadlineGeneration &+= 1
        let generation = deadlineGeneration
        let duration = UInt64(max(0, seconds) * 1_000_000_000)
        let current = now()
        let expires = current.addingReportingOverflow(duration).overflow ? UInt64.max : current + duration
        deadline = Deadline(wait: wait, expires: expires, generation: generation)
        schedule(seconds) { [weak self] in self?.deadlineFired(generation) }
    }
    private func clearDeadline() { deadlineGeneration &+= 1; deadline = nil }
    private func deadlineFired(_ generation: UInt64) {
        guard let d = deadline, d.generation == generation else { return }
        let current = now()
        if current < d.expires {
            schedule(Double(d.expires - current) / 1_000_000_000) { [weak self] in self?.deadlineFired(generation) }
            return
        }
        expire(d.wait)
    }
    private func claim(_ wait: Wait) -> Bool {
        guard let d = deadline, d.wait == wait else { return false }
        if now() >= d.expires { expire(wait); return false }
        clearDeadline(); return true
    }
    private func expire(_ wait: Wait) {
        guard deadline?.wait == wait, isRunning else { return }
        clearDeadline()
        if wait == .reap {
            var result = pendingFailure ?? failure(currentStep, timeoutPresentation(wait))
            result.canRollback = false
            result.details = ([result.details, AppLocalization.string(
                "create.process-exit-unconfirmed", defaultValue: "Process termination has not been confirmed; removal is disabled.")]
                .compactMap { $0 }).joined(separator: "\n")
            fail(result, keepSession: true)
            return
        }
        pendingFailure = pendingFailure ?? failure(currentStep, timeoutPresentation(wait))
        beginTermination()
    }
    private func timeoutPresentation(_ wait: Wait) -> ErrorPresentation {
        ErrorPresentation.client(
            .creationTimeout,
            technical: AppLocalization.format("create.timeout-stage", defaultValue: "Waiting stage: %@", arguments: [String(describing: wait)]),
            context: errorContext())
    }
    private func beginTermination() {
        guard !terminating, let session else { return }
        terminating = true
        arm(.reap, seconds: deadlinePolicy.reap)
        session.terminateSession()
    }

    /// The user cancels. There is no cancel message (INSTALL_MESSAGES.md 2): the client tears the session down (the socket is closed, the process
    /// of the machine is ended, SIGTERM then SIGKILL after 500 ms) and the VMHost stops the child that converts the ISO. The medium is not published
    /// and `state.json` is absent: the machine counts as not prepared. A creation then offers the rollback as after any failure. The password is wiped.
    func cancel() {
        guard isRunning, !terminating else { return }
        cancelled = true
        wipeSecrets()
        pendingFailure = pendingFailure ?? failure(currentStep, ErrorPresentation.client(.creationCancelled, context: errorContext()))
        if session == nil { fail(pendingFailure!); return }
        beginTermination()
    }

    /// The stages in which the user may cancel: while the process works for a long time (the ISO conversion, the disk image).
    var allowsCancel: Bool {
        switch phase {
        case .running(.preparingInstall), .running(.preparingDisk), .running(.attachingMedia): return !terminating
        default: return false
        }
    }

    /// The run ended because of `cancel()`.
    private(set) var cancelled = false

    var isRunning: Bool {
        if case .running = phase { return true }
        return false
    }

    var bundleURL: URL { plan.bundleURL }

    // MARK: run

    /// Starts the creation. Once: a second call does nothing.
    func start() {
        guard !started else { return }
        started = true
        if plan.disk != nil, !vmhost.isExecutable {
            // Before anything is created: no directory exists, nothing is left to remove.
            fail(.preparation, ErrorPresentation.client(
                .vmhostMissing,
                technical: AppLocalization.format("create.path-detail", defaultValue: "Path: %@", arguments: [vmhost.url.path]),
                context: errorContext()))
            return
        }
        if plan.usesExistingBundle {
            guard vmhost.isExecutable else {
                fail(.preparation, ErrorPresentation.client(
                    .vmhostMissing,
                    technical: AppLocalization.format("create.path-detail", defaultValue: "Path: %@", arguments: [vmhost.url.path]),
                    context: errorContext()), canRollback: false)
                return
            }
            startHost()
            return
        }
        phase = .running(.directories)
        guard createDirectories() else { return }
        // VM_BUNDLE 5.1 step 3 (a machine with a disk) closes the descriptor before VMHost; step 4 takes the lock inside the writer.
        lock?.release()
        lock = nil
        if plan.disk != nil {
            startHost()
        } else {
            writeConfig()
        }
    }

    private func errorContext(requestID: UInt32? = nil) -> ErrorContext {
        ErrorContext(requestID: requestID == 0 ? nil : requestID, bundleURL: plan.bundleURL)
    }

    // MARK: steps 1 and 2

    private func createDirectories() -> Bool {
        let parent = plan.bundleURL.deletingLastPathComponent()
        do {
            try FileManager.default.createDirectory(at: parent, withIntermediateDirectories: true)
        } catch {
            fail(.directories, filePresentation(BundleRemovalError.from(error)))
            return false
        }
        if !makeDirectory(plan.bundleURL, existingIsConflict: true) { return false }
        for name in Self.subdirectories where !makeDirectory(plan.bundleURL.appendingPathComponent(name, isDirectory: true), existingIsConflict: false) {
            return false
        }
        do {
            lock = try BundleWriterLock.acquire(bundle: plan.bundleURL)
            lockCreated = true
        } catch let failure as BundleWriterLockFailure {
            // The file `lock` may exist now (the open creates it before the flock): it is not ours to delete, the rollback is not offered.
            lockCreated = true
            fail(.lock, ErrorPresentation.library(.creationLockFailed, technical: failure.description, context: errorContext()))
        } catch {
            fail(.lock, ErrorPresentation.library(.creationLockFailed, technical: "\(error)", context: errorContext()))
        }
        return lock != nil
    }

    /// `mkdir` with 0700: it never succeeds on an existing object, so a directory that was there before is never claimed or removed.
    private func makeDirectory(_ url: URL, existingIsConflict: Bool) -> Bool {
        if Darwin.mkdir(url.path, 0o700) == 0 {
            createdDirectories.append(url)
            return true
        }
        let code = errno
        if code == EEXIST, existingIsConflict {
            fail(.directories, ErrorPresentation.library(
                .creationDirectoryExists,
                technical: AppLocalization.format("create.path-detail", defaultValue: "Path: %@", arguments: [url.path]),
                context: errorContext()))
        } else {
            fail(.directories, filePresentation(.io(code), path: url.path))
        }
        return false
    }

    private func filePresentation(_ error: BundleRemovalError, path: String? = nil) -> ErrorPresentation {
        var technical = [error.details, path.map {
            AppLocalization.format("create.path-detail", defaultValue: "Path: %@", arguments: [$0])
        }].compactMap { $0 }
        if technical.isEmpty { technical = ["\(error)"] }
        return ErrorPresentation.library(error.issue, technical: technical.joined(separator: "\n"), context: errorContext())
    }

    // MARK: step 3 (the VMHost session)

    private func startHost() {
        phase = .running(.startingHost)
        arm(.ready, seconds: deadlinePolicy.ready)
        let launch = ControlClientLaunch(vmhostPath: vmhost.url.path, bundlePath: plan.bundleURL.path, displayChannel: false)
        do {
            session = try launcher(launch) { [weak self] event in self?.handle(event) }
        } catch {
            clearDeadline()
            fail(.hostStart, ErrorPresentation.client(.spawnFailed, technical: "\(error)", context: errorContext()))
        }
    }

    private func handle(_ event: ControlClientEvent) {
        guard isRunning else { return }
        if terminating {
            if case .exited(let exit) = event, claim(.reap) { sessionEnded(exit) }
            return
        }
        if let d = deadline, now() >= d.expires {
            expire(d.wait)
            if case .exited(let exit) = event, terminating && isRunning { clearDeadline(); sessionEnded(exit) }
            return
        }
        switch event {
        case .ready:
            guard claim(.ready) else { return }
            sendConfigure()
        case .progress(let kind, let completed, let total):
            if kind == Self.prepareDiskKind, deadline?.wait == .prepareDisk {
                if let d = deadline, now() >= d.expires { expire(.prepareDisk); return }
                progress = (completed, total)
            } else if kind == Self.prepareInstallKind, deadline?.wait == .prepareInstall {
                // Any sign of life moves the silence limit: it measures the VMHost, not the conversion (the VMHost repeats events by its timer).
                progress = (completed, total)
                arm(.prepareInstall, seconds: deadlinePolicy.installSilence)
            }
        case .installPhase(let phase, _):
            if deadline?.wait == .finishInstall { installPhase = phase }
            if deadline?.wait == .prepareInstall {
                installPhase = phase
                arm(.prepareInstall, seconds: deadlinePolicy.installSilence)
            }
        case .startRejected(let rejection):
            guard claim(.ready) else { return }
            // The connection ends and `exited` follows: the failure is told there, together with the end of the process.
            pendingFailure = pendingFailure ?? failure(.hostStart, ErrorPresentation.rejection(rejection, context: errorContext()))
            arm(.exit, seconds: deadlinePolicy.exit)
        case .error(let report, let requestID):
            // An `ERROR` that answers a request is handled by the completion of that request; one that is not caused by a request is the cause.
            if requestID == 0 {
                pendingFailure = pendingFailure ?? failure(currentStep, ErrorPresentation.control(report, context: errorContext(requestID: requestID)))
                if report.fatal, deadline?.wait != .exit { arm(.exit, seconds: deadlinePolicy.exit) }
            }
        case .protocolViolation(let text):
            pendingFailure = pendingFailure
                ?? failure(currentStep, ErrorPresentation.client(.protocolViolation, technical: text, context: errorContext()))
            beginTermination()
        case .stateChanged, .stats, .clipboardChanged, .agentCapabilities, .fileTransferStatus:
            break
        case .exited(let exit):
            if let d = deadline, now() >= d.expires {
                expire(d.wait)
                if terminating && isRunning { clearDeadline(); sessionEnded(exit) }
                return
            }
            clearDeadline()
            sessionEnded(exit)
        }
    }

    private var currentStep: CreateMachineFailure.Step {
        switch phase {
        case .running(.configuring): return .configure
        case .running(.attachingMedia): return .attachMedia
        case .running(.preparingDisk): return .prepareDisk
        case .running(.preparingInstall): return .prepareInstall
        case .running(.finishingInstall): return .finishInstall
        case .running(.stopping): return .stop
        case .running(.writingConfig): return .writeConfig
        default: return .hostStart
        }
    }

    private func sendConfigure() {
        guard let session else { return }
        phase = .running(.configuring)
        arm(.configure, seconds: deadlinePolicy.configure)
        // `CONFIGURE` of the creation session has no `disks`: the image does not exist yet (VM_BUNDLE 5.1 step 3).
        session.requestConfigure(plan.creationConfigure) { [weak self] result in
            guard let self, self.claim(.configure) else { return }
            switch result {
            case .success:
                if self.plan.finishInstall { self.sendFinishInstall() } else if self.plan.install == nil { self.sendPrepareDisk() } else { self.sendAttachMedia() }
            case .failure(let error): self.requestFailed(error, step: .configure)
            }
        }
    }

    private func sendPrepareDisk() {
        guard let session, let disk = plan.disk else { return }
        phase = .running(.preparingDisk)
        // S11-12: free space of the volume before `PREPARE_DISK`. Below the hard threshold no image is asked for; the session is closed with
        // `STOP` as after any refusal. A RAW image may be sparse (hypothesis), so the capacity itself is not subtracted: the VMHost checks it.
        if let available = availableSpace(plan.bundleURL), thresholds.level(availableBytes: available) == .critical {
            let technical = AppLocalization.format(
                "create.disk-space-critical",
                defaultValue: "Free space on the volume: %@; critical threshold: %@",
                arguments: [CreateMachineModel.format(available), CreateMachineModel.format(thresholds.hardBytes)])
            pendingFailure = pendingFailure
                ?? failure(.prepareDisk, ErrorPresentation.host(.diskSpacePrepareRefused, technical: technical, context: errorContext()))
            sendStop()
            return
        }
        arm(.prepareDisk, seconds: deadlinePolicy.prepareDisk)
        let request = ControlV2PrepareDisk(capacityBytes: disk.capacityBytes, name: Array(disk.name.utf8))
        session.requestPrepareDisk(request) { [weak self] result in
            guard let self, self.claim(.prepareDisk) else { return }
            switch result {
            case .success: self.plan.install == nil ? self.sendStop() : self.sendPrepareInstall()
            case .failure(let error): self.requestFailed(error, step: .prepareDisk)
            }
        }
    }

    /// Profile 128: the ISO is opened read only and its descriptor goes to the VMHost (`ATTACH_RESOURCE`, role `boot_media`); the session
    /// takes it over. The VMHost needs it only for `PREPARE_INSTALL`; the guest never sees the ISO.
    private func sendAttachMedia() {
        guard let session, let install = plan.install else { return }
        phase = .running(.attachingMedia)
        let descriptor = Darwin.open(install.isoURL.path, O_RDONLY | O_CLOEXEC)
        guard descriptor >= 0 else {
            let code = errno
            pendingFailure = pendingFailure ?? failure(.attachMedia, filePresentation(.io(code), path: install.isoURL.path))
            sendStop()
            return
        }
        arm(.attachMedia, seconds: deadlinePolicy.attachMedia)
        session.requestAttachBootMedia(descriptor: descriptor) { [weak self] result in
            guard let self, self.claim(.attachMedia) else { return }
            switch result {
            case .success: self.plan.reprepare ? self.sendPrepareInstall() : self.sendPrepareDisk()
            case .failure(let error): self.requestFailed(error, step: .attachMedia)
            }
        }
    }

    /// Profile 128: `PREPARE_INSTALL`. The request is built in one place (`CreateMachineInstallPlan.prepareRequest`); the password is wiped
    /// right after the session has taken the request, whatever the answer is.
    private func sendPrepareInstall() {
        guard let session, let install = plan.install else { return }
        phase = .running(.preparingInstall)
        progress = nil
        arm(.prepareInstall, seconds: deadlinePolicy.installSilence)
        let request = install.prepareRequest()
        session.requestPrepareInstall(request) { [weak self] result in
            request.password.wipe()
            guard let self, self.claim(.prepareInstall) else { return }
            switch result {
            case .success: self.sendStop()
            case .failure(let error): self.requestFailed(error, step: .prepareInstall)
            }
        }
    }

    /// Manual mode: `FINISH_INSTALL` in the `stopped` session after `CONFIGURE` (INSTALL_MESSAGES.md 2). The VMHost checks the target (read only),
    /// deletes `install/media.raw` and answers `ACK` after `INSTALL_PHASE(completed)`; a failed check is `install_incomplete` and changes nothing.
    private func sendFinishInstall() {
        guard let session else { return }
        phase = .running(.finishingInstall)
        arm(.finishInstall, seconds: deadlinePolicy.finishInstall)
        session.requestFinishInstall { [weak self] result in
            guard let self, self.claim(.finishInstall) else { return }
            switch result {
            case .success: self.sendStop()
            case .failure(let error): self.requestFailed(error, step: .finishInstall)
            }
        }
    }

    /// The password does not outlive the creation: wiped when the request is sent, and again on every end of the run.
    private func wipeSecrets() { plan.install?.password?.wipe() }

    private func sendStop() {
        guard let session else { return }
        phase = .running(.stopping)
        arm(.stop, seconds: deadlinePolicy.stop)
        session.requestStop { [weak self] result in
            guard let self, self.claim(.stop) else { return }
            switch result {
            case .success:
                self.stopAcknowledged = true
                self.arm(.exit, seconds: self.deadlinePolicy.exit) // only a reaped exit completes creation
            case .failure(let error): self.requestFailed(error, step: .stop)
            }
        }
    }

    /// A refused or failed request of the session. The first cause is kept. The session is closed with `STOP` (valid in `stopped`) when
    /// the connection is alive; the failure is told when the process has exited, so the state of the files is settled by then.
    private func requestFailed(_ error: ControlClientError, step: CreateMachineFailure.Step) {
        guard session != nil else { return }
        switch error {
        case .connectionClosed:
            beginTermination() // the client still reports the reaped exit
        case .refused(let report, let requestID):
            pendingFailure = pendingFailure ?? failure(step, ErrorPresentation.control(report, context: errorContext(requestID: requestID)))
            if report.fatal { arm(.exit, seconds: deadlinePolicy.exit); return }
            if step == .stop {
                beginTermination()
            } else {
                sendStop()
            }
        default:
            pendingFailure = pendingFailure
                ?? failure(step, ErrorPresentation.client(ClientIssue(error), technical: "\(error)", context: errorContext()))
            beginTermination()
        }
    }

    private func sessionEnded(_ exit: ControlClientExit) {
        guard isRunning else { return }
        clearDeadline()
        session = nil
        if let pendingFailure {
            var result = pendingFailure
            if case .unavailable = exit.termination {
                result.canRollback = false
                result.details = ([result.details, AppLocalization.string(
                    "create.process-exit-unconfirmed", defaultValue: "Process termination has not been confirmed; removal is disabled.")]
                    .compactMap { $0 }).joined(separator: "\n")
            }
            fail(result)
            return
        }
        if case .unavailable = exit.termination {
            fail(.hostStart, ErrorPresentation.client(
                .connectionClosed,
                technical: AppLocalization.string(
                    "create.process-exit-unconfirmed", defaultValue: "Process termination has not been confirmed; removal is disabled."),
                context: errorContext()), canRollback: false)
            return
        }
        if exit.startRejection == nil, stopAcknowledged, exit.termination == .exited(0) {
            if plan.usesExistingBundle {
                if let bookmark = plan.newBootMedia { Self.replaceBootMedia(bookmark, bundle: plan.bundleURL) }
                wipeSecrets()
                phase = .succeeded
            } else {
                writeConfig()
            }
            return
        }
        if let presentation = ErrorPresentation.exit(exit, context: errorContext()) {
            fail(.hostStart, presentation)
        } else {
            // A normal end that nobody asked for (no `STOP` answered): the disk is not known to exist.
            fail(.hostStart, ErrorPresentation.client(
                .connectionClosed,
                technical: AppLocalization.string("create.process-ended-without-stop", defaultValue: "The machine process ended without a stop response."),
                context: errorContext()))
        }
    }

    /// Reads `config.plist` under the lock, sets `boot_media`, writes it. A failure changes nothing: the preparation is done and does not need it.
    static func replaceBootMedia(_ bookmark: Data, bundle: URL) {
        _ = try? BundleConfigStore.update(bundle: bundle) { config in
            guard config.machineProfile == .windowsX64, config.bootMedia != bookmark else { return false }
            config.bootMedia = bookmark
            return true
        }
    }

    // MARK: step 4

    private func writeConfig() {
        phase = .running(.writingConfig)
        do {
            try BundleConfigStore.write(plan.config, bundle: plan.bundleURL, mode: .create)
            wipeSecrets()
            phase = .succeeded
        } catch BundleConfigWriteError.lock(.busy) {
            // VM_BUNDLE 5.1 step 4: "повторите"; nothing is deleted (a false `busy` does not prove that the disk is not needed).
            fail(.writeConfig, ErrorPresentation.library(.creationRetryNeeded, context: errorContext()), canRetry: true, canRollback: false)
        } catch BundleConfigWriteError.lock(let lockFailure) {
            fail(.writeConfig, ErrorPresentation.library(.creationLockFailed, technical: lockFailure.description, context: errorContext()), canRollback: false)
        } catch BundleConfigWriteError.alreadyExists, BundleConfigWriteError.currentFileNotValid, BundleConfigWriteError.invalidConfig {
            // The directory now holds a configuration that is not ours to replace: nothing is rolled back (VM_BUNDLE 5.1, 5.2).
            fail(.writeConfig, ErrorPresentation.library(.creationConfigConflict, context: errorContext()), canRollback: false)
        } catch BundleConfigWriteError.io(let code) {
            fail(.writeConfig, filePresentation(.io(code)))
        } catch {
            fail(.writeConfig, ErrorPresentation.library(.fileSystemError, technical: "\(error)", context: errorContext()))
        }
    }

    /// "Повторить" after `busy` at step 4: only the write of `config.plist` is repeated; the directories and the image are as they were.
    func retryWriteConfig() {
        guard case .failed(let current) = phase, current.canRetry else { return }
        writeConfig()
    }

    // MARK: failures

    private func failure(
        _ step: CreateMachineFailure.Step, _ presentation: ErrorPresentation, canRetry: Bool = false, canRollback: Bool? = nil
    ) -> CreateMachineFailure {
        // What remains on the disk after the failure goes to the details; the rollback is offered when something of this run can go.
        CreateMachineFailure(
            step: step, presentation: presentation, canRetry: canRetry,
            canRollback: canRollback ?? (!plan.usesExistingBundle && !createdDirectories.isEmpty && step != .lock),
            extraDetails: leftovers())
    }

    private func fail(_ step: CreateMachineFailure.Step, _ presentation: ErrorPresentation, canRetry: Bool = false, canRollback: Bool? = nil) {
        fail(failure(step, presentation, canRetry: canRetry, canRollback: canRollback))
    }

    private func fail(_ failure: CreateMachineFailure, keepSession: Bool = false) {
        wipeSecrets()
        clearDeadline()
        lock?.release()
        lock = nil
        if !keepSession { session = nil }
        phase = .failed(failure)
    }

    /// The names that exist in the bundle directory now (a line for the details): the user sees what stays.
    private func leftovers() -> [String] {
        guard !createdDirectories.isEmpty else { return [] }
        var lines = [AppLocalization.format("create.leftover-bundle", defaultValue: "Machine folder: %@", arguments: [plan.bundleURL.path])]
        let names = remainingEntries()
        if !names.isEmpty {
            lines.append(AppLocalization.format("create.leftover-entries", defaultValue: "Remaining in the machine folder: %@", arguments: [names.joined(separator: ", ")]))
        }
        return lines
    }

    /// Names in the bundle directory and the files inside `disks/` (the image is the file that matters).
    private func remainingEntries() -> [String] {
        let fm = FileManager.default
        var result: [String] = []
        for name in (try? fm.contentsOfDirectory(atPath: plan.bundleURL.path))?.sorted() ?? [] {
            let inner = (try? fm.contentsOfDirectory(atPath: plan.bundleURL.appendingPathComponent(name).path)) ?? []
            if name == "disks", !inner.isEmpty {
                result.append(contentsOf: inner.sorted().map { "disks/\($0)" })
            } else {
                result.append(name)
            }
        }
        return result
    }

    // MARK: rollback (after the confirmation of the user)

    /// Deletes what this run created before the lock and only that: the empty directories, in reverse order. Needs the lock taken by this
    /// process again (when the file `lock` is in the bundle); without it nothing is deleted. Never deletes `lock`, the image or anything
    /// that was not created by this run. The window calls it after "Удалить частично созданную машину?" is answered "Удалить".
    @discardableResult
    func rollback() -> CreateMachineRollbackOutcome {
        guard case .failed(let current) = phase, current.canRollback, rollbackOutcome == nil, !createdDirectories.isEmpty else {
            return .notAllowed
        }
        var held: BundleWriterLock?
        if lockCreated {
            do {
                held = try BundleWriterLock.acquire(bundle: plan.bundleURL)
            } catch let failure as BundleWriterLockFailure {
                let outcome = CreateMachineRollbackOutcome.refused(lock: failure)
                rollbackOutcome = outcome
                return outcome
            } catch {
                let outcome = CreateMachineRollbackOutcome.refused(lock: .io(0))
                rollbackOutcome = outcome
                return outcome
            }
        }
        defer { held?.release() }
        var removed: [String] = []
        if plan.install != nil { removed += removeInstallFiles() }
        for directory in createdDirectories.reversed() {
            // `rmdir` removes an empty directory only: the one that holds `lock` or an image stays.
            if Darwin.rmdir(directory.path) == 0 { removed.append(relativeName(directory)) }
        }
        let outcome = CreateMachineRollbackOutcome.done(removed: removed.reversed(), remaining: remainingEntries())
        rollbackOutcome = outcome
        return outcome
    }

    /// Profile 128 (VM_BUNDLE 5.1, "Откат"): `config.plist` was never written, so there is no machine and nothing to repeat, while `install/media.raw`
    /// holds the password: `install/` goes as a whole, with `firmware/nvram.bin` and `tpm/state.bin`. These files were created by the VMHost of this
    /// run, so this is the one exception to "only what the creator made"; it needs the same lock (held by the caller). The disk image and
    /// `lock` stay. Returns the names that were removed.
    private func removeInstallFiles() -> [String] { InstallRollback.removeInstallFiles(bundle: plan.bundleURL) }

    private func relativeName(_ url: URL) -> String {
        url == plan.bundleURL ? url.lastPathComponent : url.lastPathComponent + "/"
    }

    /// The words of the confirmation dialog: exactly what will be removed and what will stay.
    var rollbackDescription: String {
        let removable = createdDirectories.reversed().map { relativeName($0) }
        var lines = [AppLocalization.format(
            "create.rollback-remove", defaultValue: "Only empty folders created during this attempt will be removed: %@.",
            arguments: [removable.joined(separator: ", ")])]
        if plan.install != nil {
            lines.append(AppLocalization.string(
                "create.rollback-install", defaultValue: "The installation medium (install) and the firmware and TPM files are removed completely: the machine was not created, and the medium holds the password."))
        }
        lines.append(AppLocalization.format(
            "create.rollback-protection",
            defaultValue: "The app does not remove the lock file or disk image. If either remains, the folder “%@” will stay and you can remove it manually in Finder.",
            arguments: [plan.bundleURL.lastPathComponent]))
        lines.append(AppLocalization.string("create.rollback-preserve-existing", defaultValue: "Existing files and folders will not be changed."))
        return lines.joined(separator: " ")
    }
}
