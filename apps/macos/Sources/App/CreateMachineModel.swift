import Combine
import Darwin
import Foundation
import ODShared
import ODLocalization

// Model of the "Create machine" wizard (S11-08a, docs/plans/STAGE_11.md section 7): the steps, their checks, the limits and the
// cancellation. No UI framework and no side effect: this file creates no directory, no file and no process; `confirm()` returns the
// plan that the window slice (S11-08b) executes. Main queue only.
//
// Steps: name, profile, (profile Windows: ISO, and the account when `asksAccount`), memory, disk, summary (`activeSteps`). The ISO is
// chosen through `NSOpenPanel` that the window injects (`CreateMachineEnvironment.pickISO`; the tests and the smoke put a closure in its
// place and never touch the panel); the model keeps the URL and a security-scoped bookmark of it (VM_BUNDLE section 4: `boot_media` is
// `data`, never a path). For a test profile the ISO is not asked: a machine with `boot_media` answers `unsupported` on START there anyway
// (CONTROL_PROTOCOL_V2.md 7.3). For the profile `windows-x64` (ADR-0034) the ISO is mandatory. The mode (`InstallMode`) is `manual` by
// default (the owner goes through Setup in the machine window); its account step follows `ManualAccount.default` (`local`: the account of
// the wizard is created in advance; `none`: no account step). `unattended` always asks the account.
//
// Rules and where they come from:
//  - machine name: `name` of `config.plist`, VM_BUNDLE 3.2: 1...128 bytes of UTF-8, no control characters (U+0000-U+001F, U+007F),
//    not only spaces. `/` and `:` are allowed in the name: the directory name replaces them by `_` (VM_BUNDLE 2 item 4). The limit of
//    249 bytes belongs to the disk image name (3.3), not to the machine name.
//  - the bundle directory is `<name derived by VM_BUNDLE 2 item 4>.odvm` in the default directory. A directory that exists is an error
//    of the step (the plan), although VM_BUNDLE 2 item 4 would add a numeric suffix: recorded in the S11-08a report section.
//  - memory: `BundleConfigLimits` 256...65536 MiB and at most half of `hw.memsize` (VM_BUNDLE 3.5 item 4, the same arithmetic as
//    `BundleConfig.launchRefusal`). A value outside is an error of the step; it is never corrected silently.
//  - disk: RAW, a multiple of 512 bytes, not zero, not above Int64.max (STORAGE_HOST_ABI_V1.md). The image is created by VMHost
//    (`PREPARE_DISK`), never by the application.

enum CreateMachineStep: Int, CaseIterable, Equatable {
    case name, profile, iso, account, memory, disk, summary
}

struct CreateMachineIssue: Equatable {
    enum Severity: Equatable { case error, warning }

    var step: CreateMachineStep
    var severity: Severity
    var message: String
}

/// One line of the profile list (closed list of S11-02 and the profile `windows-x64`).
struct CreateMachineProfileChoice: Equatable {
    var profile: MachineProfile
    var title: String
    var detail: String
}

/// What the model reads from the system; the tests replace it.
struct CreateMachineEnvironment {
    var hostMemoryBytes: UInt64
    /// The directory of new bundles (`Catalog.defaultDirectory`). It may not exist yet.
    var defaultDirectory: URL
    /// Free bytes of the volume that holds the given URL (the nearest existing ancestor); nil when it cannot be told.
    var availableSpace: (URL) -> UInt64?
    /// "Choose the ISO": the window shows `NSOpenPanel`; the tests inject a closure. `nil` is a cancelled panel.
    var pickISO: () -> URL? = { nil }
    /// The security-scoped bookmark of the chosen file (`boot_media`). The tests inject a deterministic one.
    var makeBookmark: (URL) throws -> Data = { try $0.bookmarkData(options: [.withSecurityScope], includingResourceValuesForKeys: nil, relativeTo: nil) }

    static func standard(defaultDirectory: URL, pickISO: @escaping () -> URL? = { nil }) -> CreateMachineEnvironment {
        CreateMachineEnvironment(hostMemoryBytes: ProcessInfo.processInfo.physicalMemory, defaultDirectory: defaultDirectory,
                                 availableSpace: CreateMachineModel.volumeAvailableBytes(at:), pickISO: pickISO)
    }
}

/// The disk to create in the plan.
struct CreateMachineDiskPlan: Equatable {
    var name: String
    var capacityBytes: UInt64
}

/// The installation of Windows in the plan (profile `windows-x64`). The password lives only in `password` (a `ControlV2Secret`) until the
/// executor has sent it; the executor wipes it. The plan is equal when its fields are and the secret is the same object.
struct CreateMachineInstallPlan: Equatable {
    var mode: InstallMode
    /// Manual mode only: whether the account of the wizard goes to the VMHost (`local`) or the user creates it in OOBE (`none`).
    var manualAccount: ManualAccount = .default
    var isoURL: URL
    var user: String
    var password: ControlV2Secret?
    /// `PREPARE_INSTALL.flags` bit 1 `discard_target`: the user confirmed that the target disk is erased. Set only by a repeat from `installing`
    /// or `failed`, after the confirmation sheet; a creation never sets it.
    var discardTarget = false

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.mode == rhs.mode && lhs.manualAccount == rhs.manualAccount && lhs.isoURL == rhs.isoURL && lhs.user == rhs.user && lhs.password === rhs.password
            && lhs.discardTarget == rhs.discardTarget
    }

    /// Whether the account of the wizard is asked and sent: the unattended mode always, the manual one when `manualAccount` is `local`.
    var sendsAccount: Bool { WindowsInstallRules.asksAccount(mode: mode, manualAccount: manualAccount) }

    /// The `PREPARE_INSTALL` of a creation or a retry: built by `WindowsInstallRules.prepareRequest`, the one place of the application and `odctl`.
    func prepareRequest() -> ControlV2PrepareInstall {
        WindowsInstallRules.prepareRequest(mode: mode, manualAccount: manualAccount, user: user, password: password, discardTarget: discardTarget)
    }
}

/// The result of the confirmation. Executing it is S11-08b: the order of VM_BUNDLE 5.1 (directories, `lock`, VMHost with `CONFIGURE`
/// without `disks`, `PREPARE_DISK`, `STOP`, then `config.plist` last).
struct CreateMachinePlan: Equatable {
    var bundleURL: URL
    /// The final `config.plist`: with the disk (`disks/<name>`) when one is planned.
    var config: BundleConfig
    /// The `CONFIGURE` of the creation session: the same machine WITHOUT `disks` (the image does not exist yet; VM_BUNDLE 5.1 step 3).
    var creationConfigure: ControlV2Configure
    var disk: CreateMachineDiskPlan?
    /// Only for the profile `windows-x64`.
    var install: CreateMachineInstallPlan?
    /// "Повторить установку" (profile `windows-x64`): the bundle, its `config.plist` and the disk exist; only `CONFIGURE`, the medium and
    /// `PREPARE_INSTALL` are sent (a new attempt, INSTALL_MESSAGES.md 2). No directories, no `PREPARE_DISK`, no `config.plist`, no rollback.
    var reprepare = false
    /// "Повторить установку": the bookmark of the ISO that goes to `boot_media` after the preparation (the user chose the file again, or the
    /// old bookmark was stale). Written under the bundle lock by the executor, from the file as it is then (best effort).
    var newBootMedia: Data?
    /// "Завершить установку" (manual mode): the same, with `FINISH_INSTALL` instead of the medium and `PREPARE_INSTALL`.
    var finishInstall = false
    var usesExistingBundle: Bool { reprepare || finishInstall }
}

final class CreateMachineModel: ObservableObject {
    enum Phase: Equatable { case editing, cancelled, confirmed }

    /// File name of the image of the first disk inside `disks/` (a valid name of VM_BUNDLE 3.3). The name is chosen here, not asked.
    static let diskImageName = "disk0.img"
    static let defaultDiskCapacityBytes: UInt64 = 32 << 30
    static let diskBlockBytes: UInt64 = 512
    static let bytesPerMiB: UInt64 = 1 << 20

    let environment: CreateMachineEnvironment

    @Published var name: String
    @Published var profile: MachineProfile {
        didSet { if profile != oldValue { profileDidChange() } }
    }
    @Published var memoryMiB: Int
    /// Guest vCPU count for `windows-x64`; test profiles stay at one.
    @Published var vcpuCount: Int
    /// Profile `windows-x64` only. `manual` is the default (ADR-0034 after the owner's decision).
    @Published var installMode: InstallMode = .default
    /// The account of a manual installation (`ManualAccount.default`; the probe X1 may change that constant).
    @Published var manualAccount: ManualAccount = .default
    /// The account step is asked in the unattended mode and in the manual one with a local account.
    var asksAccount: Bool { WindowsInstallRules.asksAccount(mode: installMode, manualAccount: manualAccount) }
    /// The chosen ISO and its bookmark (`boot_media`); both `nil` until the user chooses. Access to the file is held while the model lives.
    @Published private(set) var isoURL: URL?
    private(set) var isoBookmark: Data?
    @Published private(set) var isoBookmarkProblem: String?
    @Published var userName = ""
    @Published var password = ""
    @Published var passwordConfirmation = ""
    private var scopedAccess: URL?
    /// A machine with a disk does not start in this version (ISSUE-055); the default is a machine without one.
    @Published var diskEnabled: Bool
    @Published var diskCapacityBytes: UInt64
    @Published private(set) var currentStep: CreateMachineStep = .name
    @Published private(set) var phase: Phase = .editing

    init(
        environment: CreateMachineEnvironment, name: String = "", profile: MachineProfile = .displayTestPattern,
        memoryMiB: Int = BundleConfigLimits.defaultMemoryMiB
    ) {
        self.environment = environment
        self.name = name
        self.profile = profile
        self.vcpuCount = profile.vcpuCount
        self.memoryMiB = memoryMiB
        self.diskEnabled = false
        self.diskCapacityBytes = Self.defaultDiskCapacityBytes
    }

    deinit {
        scopedAccess?.stopAccessingSecurityScopedResource()
    }

    // MARK: steps of the current profile and mode

    /// The steps in order. A test profile has no ISO and no account; the manual mode has no account.
    var activeSteps: [CreateMachineStep] {
        var steps: [CreateMachineStep] = [.name, .profile]
        if profile.hasGuest {
            steps.append(.iso)
            if asksAccount { steps.append(.account) }
        }
        return steps + [.memory, .disk, .summary]
    }

    /// 1-based position of the current step among the active ones, and their number (the wizard's "Step k of n").
    var stepNumber: Int { (activeSteps.firstIndex(of: currentStep) ?? 0) + 1 }
    var stepCount: Int { activeSteps.count }

    private func profileDidChange() {
        vcpuCount = profile.vcpuCount
        if profile.hasGuest {
            diskEnabled = true
            if memoryMiB < BundleConfigLimits.windowsMinMemoryMiB { memoryMiB = BundleConfigLimits.windowsMinMemoryMiB }
            if diskCapacityBytes < Self.windowsMinDiskBytes { diskCapacityBytes = Self.windowsMinDiskBytes }
        } else {
            diskEnabled = false
            diskCapacityBytes = Self.defaultDiskCapacityBytes
        }
    }

    static let windowsMinDiskBytes = UInt64(BundleConfigLimits.windowsMinDiskGiB) << 30
    static let windowsMaxDiskBytes = UInt64(BundleConfigLimits.windowsMaxDiskGiB) << 30

    // MARK: the ISO

    /// "Choose…": asks the injected picker. A cancelled panel changes nothing.
    func chooseISO() {
        guard let url = environment.pickISO() else { return }
        setISO(url)
    }

    /// Sets the ISO: takes security-scoped access, makes the bookmark. A refusal of the bookmark is a problem of the step, never a path stub.
    func setISO(_ url: URL) {
        scopedAccess?.stopAccessingSecurityScopedResource()
        scopedAccess = nil
        isoBookmarkProblem = nil
        if url.startAccessingSecurityScopedResource() { scopedAccess = url }
        do {
            isoBookmark = try environment.makeBookmark(url)
            isoURL = url
        } catch {
            isoBookmark = nil
            isoURL = nil
            isoBookmarkProblem = "\(error)"
        }
    }

    /// Whether the chosen file is a readable, non-empty regular file now (the file may have gone since it was chosen).
    private func isoFileProblem() -> String? {
        guard let url = isoURL else {
            return AppLocalization.string("create.iso-missing", defaultValue: "Choose the Windows installation ISO file.")
        }
        return Self.isoMessage(for: url)
    }

    /// The words for a problem of the ISO file (`WindowsInstallRules.isoProblem`); the wizard and "Повторить установку" use them both.
    static func isoMessage(for url: URL) -> String? {
        switch WindowsInstallRules.isoProblem(path: url.path) {
        case nil: return nil
        case .notAFile?:
            return AppLocalization.format("create.iso-not-file", defaultValue: "“%@” is not a file that can be read. Choose the ISO again.", arguments: [url.lastPathComponent])
        case .unreadable?:
            return AppLocalization.format("create.iso-unreadable", defaultValue: "“%@” cannot be read. Choose the ISO again.", arguments: [url.lastPathComponent])
        case .empty?:
            return AppLocalization.format("create.iso-empty", defaultValue: "“%@” is empty. Choose the ISO again.", arguments: [url.lastPathComponent])
        }
    }

    // MARK: lists and derived values

    /// The closed list of profiles: the test ones are labeled as test-only (the plan: "тестовый, без гостя").
    var profileChoices: [CreateMachineProfileChoice] {
        MachineProfile.allCases.map { profile in
            switch profile {
            case .displayTestPattern:
                return CreateMachineProfileChoice(
                    profile: profile,
                    title: AppLocalization.string("create.profile-single-title", defaultValue: "Test Pattern, One Display"),
                    detail: AppLocalization.string("create.profile-test-detail", defaultValue: "Test only, no guest"))
            case .displayTwoScreensTest:
                return CreateMachineProfileChoice(
                    profile: profile,
                    title: AppLocalization.string("create.profile-dual-title", defaultValue: "Test Pattern, Two Displays"),
                    detail: AppLocalization.string("create.profile-test-detail", defaultValue: "Test only, no guest"))
            case .windowsX64:
                return CreateMachineProfileChoice(
                    profile: profile,
                    title: AppLocalization.string("create.profile-windows-title", defaultValue: "Windows 11 (x64)"),
                    detail: AppLocalization.string("create.profile-windows-detail", defaultValue: "Install from an ISO"))
            }
        }
    }

    /// The memory limit relative to the host in MiB (half of `hw.memsize`, rounded down).
    var hostMemoryLimitMiB: Int { Int(environment.hostMemoryBytes / Self.bytesPerMiB / 2) }

    /// Name of the directory of the bundle: VM_BUNDLE 2 item 4 without the numeric suffix.
    var bundleDirectoryName: String { Self.bundleDirectoryName(for: name) }

    var bundleURL: URL { environment.defaultDirectory.appendingPathComponent(bundleDirectoryName, isDirectory: true) }

    /// Free bytes of the volume of the default directory (the "disk" step shows it); nil when unknown.
    var availableSpaceBytes: UInt64? { environment.availableSpace(environment.defaultDirectory) }

    static func bundleDirectoryName(for name: String) -> String {
        var scalars = String.UnicodeScalarView()
        for scalar in name.unicodeScalars {
            if scalar == "/" || scalar == ":" || scalar.value < 0x20 || scalar.value == 0x7F {
                scalars.append("_")
            } else {
                scalars.append(scalar)
            }
        }
        var text = String(scalars)
        if text.hasPrefix(".") { text = "_" + text.dropFirst() }
        if text.allSatisfy({ $0 == "_" || $0 == " " }) { text = "Machine" }
        return text + CatalogLimits.bundleSuffix
    }

    // MARK: checks

    /// The issues of one step, errors first. Computed from the current values and the file system each time: nothing is cached.
    func issues(for step: CreateMachineStep) -> [CreateMachineIssue] {
        switch step {
        case .name: return nameIssues()
        case .profile: return []  // `profile` is a `MachineProfile`: the closed list is the type
        case .iso: return isoIssues()
        case .account: return accountIssues()
        case .memory: return memoryIssues()
        case .disk: return diskIssues()
        case .summary: return summaryIssues()
        }
    }

    func errors(for step: CreateMachineStep) -> [CreateMachineIssue] { issues(for: step).filter { $0.severity == .error } }

    func warnings(for step: CreateMachineStep) -> [CreateMachineIssue] { issues(for: step).filter { $0.severity == .warning } }

    /// Whether the current step has no error (warnings do not block).
    var canAdvance: Bool { phase == .editing && currentStep != .summary && errors(for: currentStep).isEmpty }

    /// The error of an inactive step does not count: the account of the manual mode is not asked.
    private var activeErrors: [CreateMachineIssue] { activeSteps.filter { $0 != .summary }.flatMap { errors(for: $0) } }

    /// Whether every step is valid and the wizard stands on the summary.
    var canConfirm: Bool {
        phase == .editing && currentStep == .summary && activeErrors.isEmpty
    }

    private func error(_ step: CreateMachineStep, _ message: String) -> CreateMachineIssue {
        CreateMachineIssue(step: step, severity: .error, message: message)
    }

    private func warning(_ step: CreateMachineStep, _ message: String) -> CreateMachineIssue {
        CreateMachineIssue(step: step, severity: .warning, message: message)
    }

    private func nameIssues() -> [CreateMachineIssue] {
        let bytes = name.utf8.count
        if bytes == 0 {
            return [error(.name, AppLocalization.string("create.name-empty", defaultValue: "Enter a machine name."))]
        }
        if bytes > BundleConfigLimits.maxNameBytes {
            return [error(.name, AppLocalization.format(
                "create.name-too-long", defaultValue: "The name is too long: %ld UTF-8 bytes; the maximum is %ld.",
                arguments: [bytes, BundleConfigLimits.maxNameBytes]))]
        }
        if name.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7F }) {
            return [error(.name, AppLocalization.string("create.name-control-character", defaultValue: "The name contains a control character. Remove it."))]
        }
        if name.trimmingCharacters(in: .whitespaces).isEmpty {
            return [error(.name, AppLocalization.string("create.name-spaces-only", defaultValue: "The name contains only spaces. Enter a machine name."))]
        }
        if entryExists(at: bundleURL) {
            return [error(.name, AppLocalization.format(
                "create.name-already-exists", defaultValue: "A machine with this name already exists: “%@” is taken in “%@”. Choose a different name.",
                arguments: [bundleDirectoryName, environment.defaultDirectory.path]))]
        }
        return []
    }

    private func isoIssues() -> [CreateMachineIssue] {
        if let problem = isoBookmarkProblem {
            return [error(.iso, AppLocalization.format(
                "create.iso-bookmark-failed", defaultValue: "Access to the file could not be saved: %@. Choose the ISO again.", arguments: [problem]))]
        }
        if let problem = isoFileProblem() { return [error(.iso, problem)] }
        return []
    }

    private func accountIssues() -> [CreateMachineIssue] {
        InstallCredentialMessages.problems(user: userName, password: password, confirmation: passwordConfirmation).map { error(.account, $0) }
    }

    private func memoryIssues() -> [CreateMachineIssue] {
        let allowedVcpuCounts = profile.hasGuest ? BundleConfigLimits.windowsVcpuCounts : [profile.vcpuCount]
        if !allowedVcpuCounts.contains(vcpuCount) {
            return [error(.memory, AppLocalization.string(
                "create.cpu-count-invalid", defaultValue: "Choose either 2 or 4 CPU cores."))]
        }
        let minimum = profile.hasGuest ? BundleConfigLimits.windowsMinMemoryMiB : BundleConfigLimits.minMemoryMiB
        let maximum = BundleConfigLimits.maxMemoryMiB
        if memoryMiB < minimum || memoryMiB > maximum {
            return [error(.memory, AppLocalization.format(
                "create.memory-range", defaultValue: "Memory %ld MiB is outside the allowed range of %ld to %ld MiB.",
                arguments: [memoryMiB, minimum, maximum]))]
        }
        let limit = hostMemoryLimitMiB
        if memoryMiB > limit {
            return [error(.memory, AppLocalization.format(
                "create.memory-host-limit", defaultValue: "Memory %ld MiB exceeds half of this computer’s memory; the maximum is %ld MiB.",
                arguments: [memoryMiB, limit]))]
        }
        return []
    }

    private func diskIssues() -> [CreateMachineIssue] {
        guard diskEnabled else { return [] }
        let capacity = diskCapacityBytes
        if profile.hasGuest, !(Self.windowsMinDiskBytes...Self.windowsMaxDiskBytes).contains(capacity) {
            return [error(.disk, AppLocalization.format(
                "create.disk-windows-range", defaultValue: "The disk of a Windows machine must be %ld to %ld GiB.",
                arguments: [BundleConfigLimits.windowsMinDiskGiB, BundleConfigLimits.windowsMaxDiskGiB]))]
        }
        if capacity == 0 {
            return [error(.disk, AppLocalization.string("create.disk-zero", defaultValue: "Disk capacity cannot be zero."))]
        }
        if capacity % Self.diskBlockBytes != 0 {
            return [error(.disk, AppLocalization.format(
                "create.disk-block-size", defaultValue: "Disk capacity must be a multiple of %llu bytes.", arguments: [Self.diskBlockBytes]))]
        }
        if capacity > UInt64(Int64.max) {
            return [error(.disk, AppLocalization.format(
                "create.disk-too-large", defaultValue: "Disk capacity exceeds the limit of %lld bytes.", arguments: [Int64.max]))]
        }
        if let available = availableSpaceBytes, capacity > available {
            return [warning(.disk, AppLocalization.format(
                "create.disk-exceeds-free-space",
                defaultValue: "Disk capacity (%@) exceeds free space on the volume (%@). The image is sparse and may not reserve disk space (this is an unverified assumption), but the machine process will refuse creation if free space is below the requested capacity.",
                arguments: [Self.format(capacity), Self.format(available)]))]
        }
        return []
    }

    private func summaryIssues() -> [CreateMachineIssue] {
        var result: [CreateMachineIssue] = []
        // Errors of the earlier steps: the summary cannot be confirmed while one stands.
        result += activeErrors
        if profile.hasGuest {
            result += windowsWarnings()
        } else if diskEnabled {
            result.append(warning(.summary, AppLocalization.string(
                "create.disk-not-runnable-warning",
                defaultValue: "Machines with a disk cannot run in this version until the storage reliability work (stage 9) is complete: launch will be refused with “unsupported_durability”. The disk will be created, but the machine cannot be used yet.")))
            result += warnings(for: .disk)
        } else {
            result += warnings(for: .disk)
        }
        return result
    }

    /// The warnings of ADR-0034 that the summary shows before "Create".
    private func windowsWarnings() -> [CreateMachineIssue] {
        var result: [CreateMachineIssue] = []
        func add(_ key: String, _ text: String) { result.append(warning(.summary, AppLocalization.string(key, defaultValue: text))) }
        if installMode == .unattended {
            add("create.warn-autologon", "The account signs in automatically at every start (permanent automatic sign-in): anyone who can start this machine gets access to it. The password is also kept inside the Windows disk.")
            add("create.warn-edition", "The edition is chosen automatically: Windows 11 Pro, otherwise the first edition on the disc.")
            add("create.warn-no-input", "You cannot type into the machine yet: the installation runs by itself and you can only watch the screen.")
        } else {
            add("create.warn-manual", "The installation runs in the machine window and you go through Windows Setup yourself. The installation medium stays attached until you choose “Finish Installation”.")
            add("create.warn-manual-stop", "Stopping the machine is the same as cutting the power: Windows may need to repair itself on the next start. Shut Windows down from its own Start menu when you can.")
            add("create.warn-manual-latency", "The machine may react to the keyboard and mouse with a delay while Windows Setup runs; wait for the screen to change before pressing again.")
        }
        add("create.warn-durability", "The disk of a Windows machine has no durability guarantee: if the power is cut or the machine process is stopped, the disk can be damaged and the installation may have to start over.")
        add("create.warn-space", "About 9 GB are needed for the installation medium until the installation ends, plus the disk itself (it grows as Windows is installed).")
        add("create.warn-duration", "The installation takes hours; the time has not been measured yet.")
        result += warnings(for: .disk)
        return result
    }

    /// `lstat`: a dangling symlink and a file with this name count as taken, nothing is followed.
    private func entryExists(at url: URL) -> Bool {
        var info = stat()
        return lstat(url.path, &info) == 0
    }

    // MARK: navigation

    /// Moves to the next step when the current one has no error. A refusal changes nothing: the issues are read with `issues(for:)`.
    @discardableResult
    func advance() -> Bool {
        let steps = activeSteps
        guard canAdvance, let index = steps.firstIndex(of: currentStep), index + 1 < steps.count else { return false }
        currentStep = steps[index + 1]
        return true
    }

    /// Moves back one step; the values stay as they are.
    func back() {
        let steps = activeSteps
        guard phase == .editing, let index = steps.firstIndex(of: currentStep), index > 0 else { return }
        currentStep = steps[index - 1]
    }

    /// Cancellation at any step: nothing exists to remove, because this model creates nothing.
    func cancel() {
        guard phase == .editing else { return }
        clearCredentials()
        phase = .cancelled
    }

    /// The password does not stay in the model: it goes out at `confirm()` or is dropped here.
    func clearCredentials() {
        password = ""
        passwordConfirmation = ""
    }

    /// The confirmation: checks every step again (the directory may have appeared meanwhile) and returns the plan; creates nothing.
    func confirm() -> CreateMachinePlan? {
        guard canConfirm else { return nil }
        var config = BundleConfig(name: name, machineProfile: profile)
        config.memoryMiB = memoryMiB
        if profile == .windowsX64, let isoURL, let isoBookmark {
            // VM_BUNDLE 5.1 (profile `windows-x64`): the session of the creation configures the final machine, with its disk and `boot_media`.
            config = WindowsInstallRules.bundleConfig(name: name, memoryMiB: memoryMiB, bootMedia: isoBookmark, vcpuCount: vcpuCount)
            let secret = asksAccount ? ControlV2Secret.utf8(of: password) : nil
            let install = CreateMachineInstallPlan(
                mode: installMode, manualAccount: manualAccount, isoURL: isoURL, user: asksAccount ? userName : "", password: secret)
            clearCredentials()
            phase = .confirmed
            return CreateMachinePlan(
                bundleURL: bundleURL, config: config, creationConfigure: config.controlConfigure(),
                disk: CreateMachineDiskPlan(name: BundleConfigLimits.windowsDiskName, capacityBytes: diskCapacityBytes), install: install)
        }
        let creation = config.controlConfigure() // before the disk is added: PREPARE_DISK runs in a session without `disks`
        var disk: CreateMachineDiskPlan?
        if diskEnabled {
            config.disks = [BundleDisk(location: .inBundle(name: Self.diskImageName))]
            disk = CreateMachineDiskPlan(name: Self.diskImageName, capacityBytes: diskCapacityBytes)
        }
        phase = .confirmed
        return CreateMachinePlan(bundleURL: bundleURL, config: config, creationConfigure: creation, disk: disk, install: nil)
    }

    // MARK: summary text

    /// Lines of the summary step: label and value.
    func summaryLines() -> [(label: String, value: String)] {
        var lines: [(label: String, value: String)] = [
            (AppLocalization.string("create.summary-name", defaultValue: "Name"), name),
            (AppLocalization.string("create.summary-profile", defaultValue: "Profile"),
             profileChoices.first { $0.profile == profile }.map {
                 AppLocalization.format("create.summary-profile-value", defaultValue: "%@ (%@)", arguments: [$0.title, $0.detail])
             } ?? profile.rawValue),
        ]
        if profile.hasGuest {
            lines.append((AppLocalization.string("create.summary-install-mode", defaultValue: "Installation"), installMode == .manual
                ? AppLocalization.string("create.summary-mode-manual", defaultValue: "Manual, in the machine window")
                : AppLocalization.string("create.summary-mode-unattended", defaultValue: "Unattended")))
            lines.append((AppLocalization.string("create.summary-iso", defaultValue: "ISO file"), isoURL?.lastPathComponent ?? ""))
            if asksAccount {
                // The password is never shown, not even masked by its length.
                lines.append((AppLocalization.string("create.summary-user", defaultValue: "User"), userName))
            }
        }
        lines += [
            (AppLocalization.string("create.summary-memory", defaultValue: "Memory"),
             AppLocalization.format("create.summary-memory-value", defaultValue: "%ld MiB", arguments: [memoryMiB])),
        ]
        if profile.hasGuest {
            lines.append((AppLocalization.string("create.summary-cpus", defaultValue: "Processors"), String(vcpuCount)))
        }
        lines += [
            (AppLocalization.string("create.summary-disk", defaultValue: "Disk"), diskEnabled
                ? AppLocalization.format("create.summary-disk-value", defaultValue: "RAW, %@", arguments: [Self.format(diskCapacityBytes)])
                : AppLocalization.string("create.summary-none", defaultValue: "None")),
            (AppLocalization.string("create.summary-folder", defaultValue: "Folder"), bundleURL.path),
        ]
        if diskEnabled {
            let file = profile.hasGuest ? BundleConfigLimits.windowsDiskName : Self.diskImageName
            lines.insert((AppLocalization.string("create.summary-disk-file", defaultValue: "Disk file"), "disks/\(file)"), at: lines.count - 1)
        }
        return lines
    }

    // MARK: system

    static func format(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(min(bytes, UInt64(Int64.max))), countStyle: .binary)
    }

    /// `volumeAvailableCapacityForImportantUsageKey` of the nearest existing ancestor (the default directory is created lazily).
    static func volumeAvailableBytes(at url: URL) -> UInt64? {
        var probe = url
        var info = stat()
        while lstat(probe.path, &info) != 0 {
            let parent = probe.deletingLastPathComponent()
            if parent.path == probe.path { return nil }
            probe = parent
        }
        guard let values = try? probe.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]),
              let available = values.volumeAvailableCapacityForImportantUsage, available >= 0 else { return nil }
        return UInt64(available)
    }
}

extension MachineController {
    /// Only a stopped, diskless, uncomplicated test-profile bundle can seed the creation wizard. The new bundle is built by the normal
    /// executor and receives a fresh identity; this predicate does not imply that any source bundle data is copied.
    var canDuplicate: Bool {
        guard runState == .stopped, !hasSession, !requestInFlight, let config else { return false }
        guard config.machineProfile == .displayTestPattern || config.machineProfile == .displayTwoScreensTest else { return false }
        return config.disks.isEmpty && config.bootMedia == nil && config.sharedFolders.isEmpty && config.network == .none
            && !config.audio && !config.clipboardSync && config.displayScreens == config.machineProfile.screens
    }
}

/// The words for the problems of the account of an unattended installation: the wizard and "Повторить установку" say the same.
enum InstallCredentialMessages {
    static func problems(user: String, password: String, confirmation: String) -> [String] {
        var result: [String] = []
        switch InstallCredentialRules.userProblem(user) {
        case nil: break
        case .empty?: result.append(AppLocalization.string("create.user-empty", defaultValue: "Enter a user name."))
        case .tooLong?:
            result.append(AppLocalization.format("create.user-too-long", defaultValue: "The user name is too long; the maximum is %ld characters.", arguments: [InstallCredentialRules.maxUserLength]))
        case .badCharacter?:
            result.append(AppLocalization.string("create.user-characters", defaultValue: "The user name may contain only the letters A–Z and a–z, digits, “_” and “-”."))
        case .reservedName?:
            result.append(AppLocalization.string("create.user-reserved", defaultValue: "This user name is reserved by Windows. Choose another."))
        }
        switch InstallCredentialRules.passwordProblem(password) {
        case nil: break
        case .empty?: result.append(AppLocalization.string("create.password-empty", defaultValue: "Enter a password."))
        case .tooLong?:
            result.append(AppLocalization.format("create.password-too-long", defaultValue: "The password is too long; the maximum is %ld characters.", arguments: [InstallCredentialRules.maxPasswordCharacters]))
        case .controlCharacter?, .notUTF8?:
            result.append(AppLocalization.string("create.password-control", defaultValue: "The password must not contain line breaks or control characters."))
        case .notXMLCharacter?:
            result.append(AppLocalization.string("create.password-characters", defaultValue: "The password contains a character that the installation cannot use."))
        }
        if password != confirmation {
            result.append(AppLocalization.string("create.password-mismatch", defaultValue: "The password and its confirmation are different."))
        }
        return result
    }
}
