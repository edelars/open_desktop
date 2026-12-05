import Darwin
import Foundation
import ODShared

// `odctl create` (S11-13): the order of VM_BUNDLE.md 5.1, the same as `CreateMachineExecutor` of the application (S11-08b), written for a
// process without a window. The executor lives in the application target (it uses its error presentation and `Combine`); the rules are
// repeated here on the shared types and the differences are listed in docs/specs/CLI.md section 7.
//
//  1. `mkdir <name>.odvm` (0700); an existing name is an error (no numeric suffix, unlike VM_BUNDLE 2 item 4) and the existing directory is
//     never touched;
//  2. `disks/ logs/ firmware/ tpm/ snapshots/`, then `lock` taken by `BundleWriterLock`;
//  3. with `--disk-gib`: the lock is released, `od-vmhost` starts (it takes the lock itself), `CONFIGURE` WITHOUT `disks`, `PREPARE_DISK`, `STOP`,
//     the process exits. Without it no VMHost is started;
//  4. `config.plist` with `disks`, the last file: a bundle without it is not a machine.
// A failure leaves what exists on disk and says where it is: nothing is deleted without the user (the application asks in a dialog; the CLI
// has no dialog). The CLI creates one disk, `disks/disk0.img`, RAW.

let diskImageName = "disk0.img"
let creationSubdirectories = ["disks", "logs", "firmware", "tpm", "snapshots"]

/// VM_BUNDLE 3.2: 1...128 bytes of UTF-8, no control characters, not only spaces.
func validateMachineName(_ name: String) throws {
    let bytes = name.utf8.count
    if bytes == 0 { throw CLIFailure.usage("Имя машины пустое") }
    if bytes > BundleConfigLimits.maxNameBytes {
        throw CLIFailure.usage("Имя слишком длинное: \(bytes) байт в UTF-8, допустимо не больше \(BundleConfigLimits.maxNameBytes)")
    }
    if name.unicodeScalars.contains(where: { $0.value < 0x20 || $0.value == 0x7F }) {
        throw CLIFailure.usage("В имени есть управляющий символ")
    }
    if name.trimmingCharacters(in: .whitespaces).isEmpty { throw CLIFailure.usage("Имя состоит только из пробелов") }
}

private func filesFailure(_ code: Int32, path: String) -> CLIFailure {
    CLIFailure.library(LibraryIssue(errno: code), details: ["errno: \(code) (\(String(cString: strerror(code))))", "Путь: \(path)"])
}

/// What remains after a failed creation, for the details: the directory and the names inside.
private func leftoverDetails(_ bundle: URL, created: Bool) -> [String] {
    guard created else { return [] }
    var lines = ["Каталог машины: \(bundle.path)"]
    let fm = FileManager.default
    var names: [String] = []
    for name in (try? fm.contentsOfDirectory(atPath: bundle.path))?.sorted() ?? [] {
        let inner = (try? fm.contentsOfDirectory(atPath: bundle.appendingPathComponent(name).path)) ?? []
        if name == "disks", !inner.isEmpty {
            names.append(contentsOf: inner.sorted().map { "disks/\($0)" })
        } else {
            names.append(name)
        }
    }
    if !names.isEmpty { lines.append("В каталоге машины остались: " + names.joined(separator: ", ")) }
    return lines
}

func runCreate(_ parsed: ParsedArguments) throws -> Int32 {
    let json = parsed.flag("--json")
    let name = try require(parsed, "--name")
    try validateMachineName(name)
    let profileText = try require(parsed, "--profile")
    guard let profile = MachineProfile(rawValue: profileText) else {
        throw CLIFailure.usage("Неизвестный профиль «\(profileText)»", details: ["Профили: " + MachineProfile.allCases.map(\.rawValue).joined(separator: ", ")])
    }
    if profile.hasGuest { return try runCreateWindows(parsed, name: name, json: json) }
    for option in ["--iso", "--mode", "--user", "--password-file"] where parsed.value(option) != nil {
        throw CLIFailure.usage("Параметр \(option) допустим только для профиля windows-x64")
    }
    let memoryMiB = try integerOption(try require(parsed, "--memory-mib"), "--memory-mib",
                                      range: BundleConfigLimits.minMemoryMiB...BundleConfigLimits.maxMemoryMiB)
    // `--disk-gib` is a whole number of GiB (a multiple of 512 bytes, not zero, within Int64: STORAGE_HOST_ABI_V1.md).
    let diskGiB = try parsed.value("--disk-gib").map { try integerOption($0, "--disk-gib", range: 1...(1 << 20)) }

    var config = BundleConfig(name: name, machineProfile: profile)
    config.memoryMiB = memoryMiB
    let creationConfigure = config.controlConfigure() // before the disk is added: PREPARE_DISK runs in a session without `disks`
    // The checks of VM_BUNDLE 3.5 for the machine itself (the disk is not part of it: it does not start before S9-06).
    if let refusal = config.launchRefusal(), case .hostMemoryExceeded = refusal { throw CLIFailure.refusal(refusal) }
    var vmhost: String?
    if diskGiB != nil { vmhost = try locateVMHost(option: parsed.value("--vmhost")) } // before anything is created
    var capacityBytes: UInt64?
    if let diskGiB {
        capacityBytes = UInt64(diskGiB) << 30
        config.disks = [BundleDisk(location: .inBundle(name: diskImageName))]
    }

    let catalog = makeCatalog(library: parsed.value("--library"))
    let bundle = catalog.defaultDirectory.appendingPathComponent(BundleNaming.directoryName(for: name), isDirectory: true)
    var created = false
    do {
        try createDirectories(bundle: bundle, created: &created)
        if let vmhost, let capacityBytes {
            try prepareDisk(vmhost: vmhost, bundle: bundle, configure: creationConfigure, capacity: capacityBytes)
        }
        try writeConfig(config, bundle: bundle)
    } catch var failure as CLIFailure {
        failure.details += leftoverDetails(bundle, created: created)
        throw failure
    }
    // The machine is created in the default directory of the library, where the catalog finds it by scanning. It is added to the index too
    // when there is one, so that a machine of a library with an index is listed. A failure to write the index is a warning: the machine exists.
    var warnings: [String] = []
    catalog.load()
    do {
        _ = try catalog.add(bundle: bundle)
    } catch {
        let issue = (error as? CatalogError).map(LibraryIssue.init) ?? .indexWriteFailed
        let entry = ErrorCatalog.entry(for: issue)
        warnings.append(entry.title + ". " + entry.explanation + " " + entry.action)
    }
    if json {
        Output.json([
            "command": "create", "ok": true, "name": name, "path": bundle.path, "profile": profile.rawValue, "memory_mib": memoryMiB,
            "disk_bytes": capacityBytes.map { Int64($0) as Any } ?? NSNull(), "vmhost_started": diskGiB != nil, "warnings": warnings,
        ])
    } else {
        Output.stdout("Машина создана: \(name) (test-only, без гостя)")
        Output.stdout("Каталог: \(bundle.path)")
        if let diskGiB { Output.stdout("Диск: disks/\(diskImageName), \(diskGiB) ГиБ (машина с диском не запускается до этапа 9)") }
        for warning in warnings { Output.stderr("Предупреждение: \(warning)") }
    }
    return ExitCode.success.rawValue
}

// MARK: steps 1 and 2

/// Takes `lock` and releases it at once: step 3 closes the descriptor before a VMHost starts, step 4 takes the lock again inside the writer.
private func createDirectories(bundle: URL, created: inout Bool) throws {
    do {
        try FileManager.default.createDirectory(at: bundle.deletingLastPathComponent(), withIntermediateDirectories: true)
    } catch {
        throw CLIFailure.library(.fileSystemError, details: ["\(error)", "Путь: \(bundle.deletingLastPathComponent().path)"])
    }
    if Darwin.mkdir(bundle.path, 0o700) != 0 {
        let code = errno
        if code == EEXIST { throw CLIFailure.library(.creationDirectoryExists, details: ["Путь: \(bundle.path)"]) }
        throw filesFailure(code, path: bundle.path)
    }
    created = true
    for name in creationSubdirectories {
        let path = bundle.appendingPathComponent(name, isDirectory: true).path
        if Darwin.mkdir(path, 0o700) != 0 { throw filesFailure(errno, path: path) }
    }
    let lock: BundleWriterLock
    do {
        lock = try BundleWriterLock.acquire(bundle: bundle)
    } catch let failure as BundleWriterLockFailure {
        throw CLIFailure.library(.creationLockFailed, details: [failure.description])
    }
    lock.release()
}

// MARK: step 3

private func prepareDisk(vmhost: String, bundle: URL, configure: ControlV2Configure, capacity: UInt64) throws {
    let session: HostSession
    do {
        session = try HostSession(vmhost: vmhost, bundle: bundle)
    } catch {
        throw CLIFailure.client(.spawnFailed, details: ["\(error)"])
    }
    func fail(_ failure: CLIFailure) -> CLIFailure {
        session.finish()
        return failure
    }
    switch session.waitReady(timeout: 30) {
    case .ready?: break
    case .ended(let end)?: throw failure(ofEnd: end)
    case nil: throw fail(CLIFailure.client(.notReady))
    }
    if case .failure(let error) = session.send(.configure(configure)) { throw fail(failure(of: error, session: session)) }
    // The disk may be large: the image is created by the VMHost (sparse), the wait is long enough for a slow volume.
    let prepare = ControlV2PrepareDisk(capacityBytes: capacity, name: Array(diskImageName.utf8))
    if case .failure(let error) = session.send(.prepareDisk(prepare), timeout: 300) { throw fail(failure(of: error, session: session)) }
    if case .failure(let error) = session.send(.stop(operationID: 0)) { throw fail(failure(of: error, session: session)) }
    guard let end = session.finish(sendStop: false) else { throw CLIFailure.client(.connectionClosed) }
    if let failure = CLIFailure.processEnd(end) { throw failure }
    guard end.termination == .exited(0) else {
        // A normal end that nobody asked for cannot be told from here: the disk is not known to exist.
        throw CLIFailure.client(.connectionClosed, details: ["Процесс машины завершился без ответа на остановку"])
    }
}

// MARK: step 4

private func writeConfig(_ config: BundleConfig, bundle: URL) throws {
    do {
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
    } catch BundleConfigWriteError.lock(.busy) {
        // VM_BUNDLE 5.1 step 4: "повторите"; nothing is deleted (a false `busy` does not prove that the disk is not needed).
        throw CLIFailure.library(.creationRetryNeeded, exit: .busy)
    } catch BundleConfigWriteError.lock(let lockFailure) {
        throw CLIFailure.library(.creationLockFailed, details: [lockFailure.description])
    } catch BundleConfigWriteError.alreadyExists, BundleConfigWriteError.currentFileNotValid, BundleConfigWriteError.invalidConfig {
        throw CLIFailure.library(.creationConfigConflict)
    } catch BundleConfigWriteError.io(let code) {
        throw filesFailure(code, path: bundle.appendingPathComponent(BundleConfigLimits.fileName).path)
    } catch {
        throw CLIFailure.library(.fileSystemError, details: ["\(error)"])
    }
}


// MARK: profile windows-x64 (ADR-0034, INSTALL_MESSAGES.md)

/// What `create --profile windows-x64` needs from the command line, checked before anything is created. The one place that decides what the
/// `PREPARE_INSTALL` of a creation holds is `windowsPrepareRequest`.
struct WindowsCreateOptions {
    var mode: InstallMode
    /// Manual mode: by the options (both `--user` and `--password-file`: `local`; none: `none`; one: exit 2). Unattended: not read.
    var manualAccount: ManualAccount = .none
    /// The unattended mode always sends the account; the manual one when both options were given (`WindowsInstallRules`).
    var sendsAccount: Bool { WindowsInstallRules.asksAccount(mode: mode, manualAccount: manualAccount) }
    var iso: String
    var user: String
    var password: ControlV2Secret?
    var memoryMiB: Int
    var diskGiB: Int
    /// `PREPARE_INSTALL.flags` bit 1 `discard_target`: only `reinstall`, only after `--yes` (the confirmation that the disk is erased).
    var discardTarget = false
}

/// The options of `create` for the profile, checked: the exit is 2 for anything wrong. The password file is read here, so a file that others can
/// read is refused before a directory exists.
/// `existingMachine` (reinstall): the machine and its disk exist, so `--memory-mib` and `--disk-gib` are not read, and the mode defaults
/// to `defaultMode` (the mode of the installation that is being restarted).
func parseWindowsCreateOptions(_ parsed: ParsedArguments, existingMachine: Bool = false, defaultMode: InstallMode = .default) throws -> WindowsCreateOptions {
    let mode: InstallMode
    if let text = parsed.value("--mode") {
        guard let value = InstallMode(rawValue: text) else {
            throw CLIFailure.usage("Параметр --mode: «\(text)» (допустимо: manual, unattended)")
        }
        mode = value
    } else {
        mode = defaultMode
    }
    let iso = try require(parsed, "--iso")
    switch WindowsInstallRules.isoProblem(path: iso) {
    case nil: break
    case .notAFile?: throw CLIFailure.usage("ISO не найден или не является обычным файлом", details: ["Путь: \(iso)"])
    case .unreadable?: throw CLIFailure.usage("ISO нельзя прочитать", details: ["Путь: \(iso)"])
    case .empty?: throw CLIFailure.usage("ISO пуст", details: ["Путь: \(iso)"])
    }
    let memory = try existingMachine ? 0 : (parsed.value("--memory-mib").map {
        try integerOption($0, "--memory-mib", range: BundleConfigLimits.windowsMinMemoryMiB...BundleConfigLimits.maxMemoryMiB)
    } ?? BundleConfigLimits.windowsMinMemoryMiB)
    let disk = try existingMachine ? 0 : (parsed.value("--disk-gib").map {
        try integerOption($0, "--disk-gib", range: BundleConfigLimits.windowsMinDiskGiB...BundleConfigLimits.windowsMaxDiskGiB)
    } ?? BundleConfigLimits.windowsMinDiskGiB)
    var user = ""
    var password: ControlV2Secret?
    // CLI.md 4.1: manual with both options is the local account (V2), with neither it is no account (V0/V1), with one it is exit 2; unattended needs both.
    var manualAccount = ManualAccount.none
    if mode == .manual {
        do {
            manualAccount = try WindowsInstallRules.manualAccount(hasUser: parsed.value("--user") != nil, hasPasswordFile: parsed.value("--password-file") != nil)
        } catch {
            throw CLIFailure.usage("Параметры --user и --password-file задаются только вместе")
        }
    }
    if !WindowsInstallRules.asksAccount(mode: mode, manualAccount: manualAccount) {
        // no account: nothing to read
    } else {
        user = try require(parsed, "--user")
        if let problem = InstallCredentialRules.userProblem(user) {
            switch problem {
            case .empty: throw CLIFailure.usage("Параметр --user: имя пустое")
            case .tooLong: throw CLIFailure.usage("Параметр --user: больше \(InstallCredentialRules.maxUserLength) символов")
            case .badCharacter: throw CLIFailure.usage("Параметр --user: допустимы только A–Z, a–z, 0–9, «_» и «-»")
            case .reservedName: throw CLIFailure.usage("Параметр --user: имя зарезервировано Windows")
            }
        }
        let file = try require(parsed, "--password-file")
        switch InstallPasswordFile.read(path: file) {
        case .success(let secret):
            if let problem = secret.withBytes({ InstallCredentialRules.passwordProblem(buffer: $0) }) {
                secret.wipe()
                switch problem {
                case .empty: throw CLIFailure.usage("Файл пароля пуст")
                case .tooLong: throw CLIFailure.usage("Пароль длиннее \(InstallCredentialRules.maxPasswordCharacters) символов")
                default: throw CLIFailure.usage("В пароле есть недопустимый символ")
                }
            }
            password = secret
        case .failure(let problem):
            let text: String
            switch problem {
            case .notRegularFile: text = "Файл пароля не является обычным файлом"
            case .notOwnedByCurrentUser: text = "Файл пароля принадлежит другому пользователю"
            case .permissionsTooOpen(let mode):
                text = "Файл пароля доступен не только владельцу (права \(String(mode, radix: 8)))"
            case .tooLarge: text = "Файл пароля слишком большой"
            case .notUTF8: text = "Файл пароля не в UTF-8"
            case .notOneLine: text = "Файл пароля должен содержать одну непустую строку"
            case .unreadable(let code): text = "Файл пароля не читается (errno \(code))"
            }
            throw CLIFailure.usage(text, details: ["Путь: \(file)", "Права: chmod 600 \(file)"])
        }
    }
    return WindowsCreateOptions(mode: mode, manualAccount: manualAccount, iso: iso, user: user, password: password, memoryMiB: memory, diskGiB: disk)
}

/// The `PREPARE_INSTALL` of the CLI: `WindowsInstallRules.prepareRequest`, the one place of the application and `odctl`.
func windowsPrepareRequest(_ options: WindowsCreateOptions) -> ControlV2PrepareInstall {
    WindowsInstallRules.prepareRequest(mode: options.mode, manualAccount: options.manualAccount, user: options.user, password: options.password,
                                       discardTarget: options.discardTarget)
}

/// The progress of `PREPARE_INSTALL` on stderr: the step when it changes ("шаг k из 6"), the bytes at every tenth of the step.
final class InstallProgressPrinter {
    private let lock = NSLock()
    private var step: UInt32 = 0
    private var tenth: UInt64 = .max

    func phase(_ event: ControlV2InstallPhase) {
        guard event.installPhase == .preparing else { return }
        lock.lock()
        defer { lock.unlock() }
        if event.step != step {
            step = event.step
            tenth = .max
            Output.stderr("шаг \(event.step) из 6")
        }
    }

    func progress(completed: UInt64, total: UInt64) {
        guard total > 0 else { return }
        lock.lock()
        defer { lock.unlock() }
        let now = min(completed, total) * 10 / total
        if now != tenth {
            tenth = now
            Output.stderr("  \(completed) из \(total) байт")
        }
    }
}

private func runCreateWindows(_ parsed: ParsedArguments, name: String, json: Bool) throws -> Int32 {
    let options = try parseWindowsCreateOptions(parsed)
    defer { options.password?.wipe() }
    let bookmark: Data
    do {
        bookmark = try URL(fileURLWithPath: options.iso).bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
    } catch {
        throw CLIFailure.library(.fileSystemError, details: ["Закладка на ISO: \(error)", "Путь: \(options.iso)"])
    }
    let config = WindowsInstallRules.bundleConfig(name: name, memoryMiB: options.memoryMiB, bootMedia: bookmark)
    if let refusal = config.launchRefusal(), case .hostMemoryExceeded = refusal { throw CLIFailure.refusal(refusal) }
    let vmhost = try locateVMHost(option: parsed.value("--vmhost")) // before anything is created
    let catalog = makeCatalog(library: parsed.value("--library"))
    let bundle = catalog.defaultDirectory.appendingPathComponent(BundleNaming.directoryName(for: name), isDirectory: true)
    var created = false
    do {
        try createDirectories(bundle: bundle, created: &created)
        try prepareInstall(vmhost: vmhost, bundle: bundle, config: config, options: options, capacity: UInt64(options.diskGiB) << 30)
        try writeConfig(config, bundle: bundle)
    } catch var failure as CLIFailure {
        // `config.plist` does not exist, so there is no machine: `install/` (the medium holds the password) goes with the firmware and TPM files.
        var removed: [String] = []
        if !FileManager.default.fileExists(atPath: bundle.appendingPathComponent(BundleConfigLimits.fileName).path), created {
            if let lock = try? BundleWriterLock.acquire(bundle: bundle) {
                removed = InstallRollback.removeInstallFiles(bundle: bundle)
                lock.release()
            } else {
                failure.details.append("Блокировка занята: install/ не удалён, удалите его вручную: \(bundle.appendingPathComponent("install").path)")
            }
        }
        if !removed.isEmpty { failure.details.append("Удалено при откате: " + removed.joined(separator: ", ")) }
        failure.details += leftoverDetails(bundle, created: created)
        throw failure
    }
    var warnings: [String] = []
    catalog.load()
    do {
        _ = try catalog.add(bundle: bundle)
    } catch {
        let issue = (error as? CatalogError).map(LibraryIssue.init) ?? .indexWriteFailed
        let entry = ErrorCatalog.entry(for: issue)
        warnings.append(entry.title + ". " + entry.explanation + " " + entry.action)
    }
    var install: [String: Any] = ["mode": options.mode.rawValue]
    if case .state(let state) = InstallStateReader.read(bundle: bundle) {
        install["mode"] = state.mode.rawValue
        install["phase"] = state.phase.rawValue
        install["attempt"] = state.attempt
        // `edition` is the choice of the automatic mode; a manual installation has none (the user chooses in Setup).
        if state.mode == .unattended { install["edition"] = ["index": state.editionIndex, "name": state.editionName] as [String: Any] }
    }
    if json {
        Output.json([
            "command": "create", "ok": true, "name": name, "path": bundle.path, "profile": MachineProfile.windowsX64.rawValue,
            "memory_mib": options.memoryMiB, "disk_bytes": Int64(options.diskGiB) << 30, "vmhost_started": true, "warnings": warnings,
            "install": install,
        ])
    } else {
        Output.stdout("Машина создана: \(name) (windows-x64, установка подготовлена, не запущена)")
        Output.stdout("Каталог: \(bundle.path)")
        Output.stdout("Диск: disks/\(BundleConfigLimits.windowsDiskName), \(options.diskGiB) ГиБ")
        for warning in warnings { Output.stderr("Предупреждение: \(warning)") }
    }
    return ExitCode.success.rawValue
}

/// `capacity` nil: the disk exists (reinstall), `PREPARE_DISK` is not sent.
private func prepareInstall(vmhost: String, bundle: URL, config: BundleConfig, options: WindowsCreateOptions, capacity: UInt64?) throws {
    let printer = InstallProgressPrinter()
    let session: HostSession
    do {
        session = try HostSession(vmhost: vmhost, bundle: bundle, onEvent: { event in
            switch event {
            case .installPhase(let phase, _): printer.phase(phase)
            case .progress(let kind, let completed, let total) where kind == UInt32(ControlV2Kind.prepareInstall.rawValue):
                printer.progress(completed: completed, total: total)
            default: break
            }
        })
    } catch {
        throw CLIFailure.client(.spawnFailed, details: ["\(error)"])
    }
    func fail(_ failure: CLIFailure) -> CLIFailure {
        session.finish()
        return failure
    }
    switch session.waitReady(timeout: 30) {
    case .ready?: break
    case .ended(let end)?: throw failure(ofEnd: end)
    case nil: throw fail(CLIFailure.client(.notReady))
    }
    // The configuration of the final machine: profile 128 with the disk and `boot_media` (VM_BUNDLE 5.1, profile windows-x64).
    if case .failure(let error) = session.send(.configure(config.controlConfigure())) { throw fail(failure(of: error, session: session)) }
    let iso = Darwin.open(options.iso, O_RDONLY | O_CLOEXEC)
    guard iso >= 0 else {
        throw fail(filesFailure(errno, path: options.iso))
    }
    if case .failure(let error) = session.attachBootMedia(descriptor: iso) { throw fail(failure(of: error, session: session)) }
    if let capacity {
        let prepare = ControlV2PrepareDisk(capacityBytes: capacity, name: Array(BundleConfigLimits.windowsDiskName.utf8))
        if case .failure(let error) = session.send(.prepareDisk(prepare), timeout: 300) { throw fail(failure(of: error, session: session)) }
    }
    let request = windowsPrepareRequest(options)
    let answer = session.prepareInstall(request)
    request.password.wipe()
    if case .failure(let error) = answer { throw fail(failure(of: error, session: session)) }
    if case .failure(let error) = session.send(.stop(operationID: 0)) { throw fail(failure(of: error, session: session)) }
    guard let end = session.finish(sendStop: false) else { throw CLIFailure.client(.connectionClosed) }
    if let failure = CLIFailure.processEnd(end) { throw failure }
    guard end.termination == .exited(0) else {
        throw CLIFailure.client(.connectionClosed, details: ["Процесс машины завершился без ответа на остановку"])
    }
}


// MARK: `odctl finish-install` (manual mode)

/// The text of the success of `finish-install` (CLI.md 4.1): the medium is gone, Setup cannot be continued, and that the system boots is not proven.
let finishInstallSuccessText = "Установка завершена: носитель удалён, продолжить Setup нельзя. Команда не доказывает, что система загружается и что OOBE пройден."

/// The object `install` of the JSON of `finish-install` (CLI.md 4.1).
func finishInstallObject() -> [String: Any] {
    ["phase": InstallState.Phase.completed.rawValue, "mode": InstallMode.manual.rawValue, "completion_source": InstallState.CompletionSource.user.rawValue]
}

/// `finish-install <name|path>`: `FINISH_INSTALL` in a `stopped` VMHost session, then `STOP`. The decision belongs to the VMHost, not to `odctl`:
/// it answers `install_not_prepared` or `unsupported` (exit 1) for a machine with no installation, an unattended one or another profile of
/// the file, and `install_incomplete` (exit 1, the check in `details`) when the target does not hold the boot files; nothing is changed then.
/// After `completed` the key `boot_media` goes from `config.plist` (the process has exited and freed the lock).
func runFinishInstall(_ parsed: ParsedArguments) throws -> Int32 {
    let json = parsed.flag("--json")
    let resolved = try resolveBundle(parsed.positional[0], library: parsed.value("--library"))
    guard let config = resolved.state.config else {
        throw CLIFailure.library(LibraryIssue(CatalogBundleStatus.config(resolved.state)) ?? .bundleInvalid, details: ["Путь: \(resolved.url.path)"])
    }
    guard config.machineProfile.hasGuest else {
        throw CLIFailure(exit: .failure, code: ControlV2ErrorCode.unsupported.wireName, title: "Эта команда не для этого профиля",
                         message: "finish-install есть только у машины windows-x64.", details: ["Профиль: \(config.machineProfile.rawValue)"])
    }
    let vmhost = try locateVMHost(option: parsed.value("--vmhost"))
    let session: HostSession
    do {
        session = try HostSession(vmhost: vmhost, bundle: resolved.url)
    } catch {
        throw CLIFailure.client(.spawnFailed, details: ["\(error)"])
    }
    func fail(_ failure: CLIFailure) -> CLIFailure {
        session.finish()
        return failure
    }
    switch session.waitReady(timeout: 30) {
    case .ready?: break
    case .ended(let end)?: throw failure(ofEnd: end)
    case nil: throw fail(CLIFailure.client(.notReady))
    }
    if case .failure(let error) = session.send(.configure(config.controlConfigure())) { throw fail(failure(of: error, session: session)) }
    if case .failure(let error) = session.finishInstall() { throw fail(failure(of: error, session: session)) }
    let sawCompleted = session.installPhase?.installPhase == .completed
    if case .failure(let error) = session.send(.stop(operationID: 0)) { throw fail(failure(of: error, session: session)) }
    guard let end = session.finish(sendStop: false) else { throw CLIFailure.client(.connectionClosed) }
    if let failure = CLIFailure.processEnd(end) { throw failure }
    guard sawCompleted else {
        // The VMHost MUST send INSTALL_PHASE(completed) before the ACK of FINISH_INSTALL (INSTALL_MESSAGES.md 8).
        throw CLIFailure.client(.protocolViolation, details: ["ACK на FINISH_INSTALL пришёл без INSTALL_PHASE(completed)"])
    }
    var warnings: [String] = []
    if config.bootMedia != nil, InstallCompletion.dropBootMedia(bundle: resolved.url, knowledge: .sawCompleted) == nil {
        warnings.append("boot_media не убран из config.plist; установка завершена, ключ будет убран перед ближайшим запуском (приложением или odctl run)")
    }
    if json {
        Output.json(["command": "finish-install", "ok": true, "name": config.name, "path": resolved.url.path, "install": finishInstallObject(), "warnings": warnings])
    } else {
        Output.stdout(finishInstallSuccessText)
        for warning in warnings { Output.stderr("Предупреждение: \(warning)") }
    }
    return ExitCode.success.rawValue
}


// MARK: `odctl reinstall` (a new preparation of an installation that exists)

/// `reinstall <name|path> --iso FILE [--mode M] [--user NAME --password-file FILE] [--yes]`: `PREPARE_INSTALL` for a machine whose files
/// exist. From `installing` and `failed` the preparation erases the target, so it needs the confirmation of the user: `--yes` sets
/// `discard_target` in the request; without `--yes` the exit is 2 and nothing is started (odctl never asks a question). From `prepared` there is
/// nothing to erase and `--yes` is not needed. The decision belongs to the VMHost (`install_exists` for a finished installation, or when the
/// confirmation is missing). The new ISO replaces `boot_media` after the preparation.
func runReinstall(_ parsed: ParsedArguments) throws -> Int32 {
    let json = parsed.flag("--json")
    let resolved = try resolveBundle(parsed.positional[0], library: parsed.value("--library"))
    guard var config = resolved.state.config else {
        throw CLIFailure.library(LibraryIssue(CatalogBundleStatus.config(resolved.state)) ?? .bundleInvalid, details: ["Путь: \(resolved.url.path)"])
    }
    guard config.machineProfile.hasGuest else {
        throw CLIFailure(exit: .failure, code: ControlV2ErrorCode.unsupported.wireName, title: "Эта команда не для этого профиля",
                         message: "reinstall есть только у машины windows-x64.", details: ["Профиль: \(config.machineProfile.rawValue)"])
    }
    var previousMode = InstallMode.default
    var erases = false
    if case .state(let state) = InstallStateReader.readEffective(bundle: resolved.url) {
        previousMode = state.mode
        erases = WindowsInstallRules.needsDiscardConfirmation(phase: state.phase)
    }
    var options = try parseWindowsCreateOptions(parsed, existingMachine: true, defaultMode: previousMode)
    defer { options.password?.wipe() }
    if erases {
        if !parsed.flag("--yes") {
            // CLI.md 4.1: a terminal gets the warning and a question; anything but `yes` is a cancel (exit 1). Without a terminal the exit is 2.
            guard isatty(STDIN_FILENO) != 0 else {
                throw CLIFailure.usage("Новая подготовка установки сотрёт диск машины: всё, что на нём записано, будет потеряно. Подтвердите параметром --yes.",
                                       details: ["Путь: \(resolved.url.path)"])
            }
            Output.stderr("Диск машины будет стёрт вместе с уже записанной системой, установочный носитель пересоздан. Введите yes, чтобы продолжить:")
            guard let answer = readLine(), answer.trimmingCharacters(in: .whitespaces) == "yes" else {
                throw CLIFailure(exit: .failure, code: "cancelled", title: "Отменено", message: "Ничего не изменено.", details: ["Путь: \(resolved.url.path)"])
            }
        }
        options.discardTarget = true
    }
    let bookmark: Data
    do {
        bookmark = try URL(fileURLWithPath: options.iso).bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
    } catch {
        throw CLIFailure.library(.fileSystemError, details: ["Закладка на ISO: \(error)", "Путь: \(options.iso)"])
    }
    config.bootMedia = bookmark
    let vmhost = try locateVMHost(option: parsed.value("--vmhost"))
    try prepareInstall(vmhost: vmhost, bundle: resolved.url, config: config, options: options, capacity: nil)
    var warnings: [String] = []
    if (try? BundleConfigStore.update(bundle: resolved.url, { stored in
        guard stored.machineProfile == .windowsX64, stored.bootMedia != bookmark else { return false }
        stored.bootMedia = bookmark
        return true
    })) == nil {
        warnings.append("boot_media в config.plist не обновлён: установка подготовлена с новым ISO, ключ обновится при следующем запуске")
    }
    var install: [String: Any] = ["mode": options.mode.rawValue]
    if case .state(let state) = InstallStateReader.read(bundle: resolved.url) {
        install["mode"] = state.mode.rawValue
        install["phase"] = state.phase.rawValue
        install["attempt"] = state.attempt
        if state.mode == .unattended { install["edition"] = ["index": state.editionIndex, "name": state.editionName] as [String: Any] }
    }
    if json {
        Output.json(["command": "reinstall", "ok": true, "name": config.name, "path": resolved.url.path, "install": install, "warnings": warnings])
    } else {
        Output.stdout("Установка подготовлена заново: \(config.name) (не запущена)")
        for warning in warnings { Output.stderr("Предупреждение: \(warning)") }
    }
    return ExitCode.success.rawValue
}
