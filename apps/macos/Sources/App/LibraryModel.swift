import Combine
import Darwin
import Foundation
import ODShared
import ODLocalization

// The library of machines as the window sees it (S11-06b): the `Catalog` (index `Library.plist`, VM_BUNDLE.md section 8) and one
// `MachineController` per listed bundle. A local observable of the library, not a global store (ARCHITECTURE section 3).
// No UI framework here, so the model is tested without windows. Main queue only (`Catalog` is not thread-safe).

enum BundleRemovalError: Error, Equatable, CustomStringConvertible {
    /// A machine with a session, or not `stopped`.
    case notStopped
    /// Files of a machine with `disks` are not deleted before S9-06 (ISSUE-055): the library entry alone may go.
    case unsupportedDurability
    case notADirectory
    /// The directory is not a bundle: VM_BUNDLE section 2 wants the suffix `.odvm` AND a regular file `config.plist` (not a link). The
    /// application deletes and lists nothing else.
    case notABundle
    /// The bundle lock is held (a VMHost of another process runs the machine).
    case inUse
    /// A POSIX error (`errno`) of the file system.
    case io(Int32)
    /// An error that has no POSIX code; the argument is its technical description (for the details only).
    case other(String)

    /// The entry of the catalog that tells this error (S11-09).
    var issue: LibraryIssue {
        switch self {
        case .notStopped: return .removalNotStopped
        case .unsupportedDurability: return .removalUnsupportedDurability
        case .notADirectory: return .notADirectory
        case .notABundle: return .notABundle
        case .inUse: return .removalInUse
        case .io(let code): return LibraryIssue(errno: code)
        case .other: return .fileSystemError
        }
    }

    /// The words for the user as a fragment of a sentence: the title of the catalog entry, no raw codes (they are in `details`).
    var description: String { ErrorPresentation.lowercasedFirst(ErrorCatalog.entry(for: issue).title) }

    /// The technical part: the code that the user does not need in the sentence.
    var details: String? {
        switch self {
        case .io(let code): return "errno \(code): \(String(cString: strerror(code)))"
        case .other(let text): return text
        default: return nil
        }
    }

    /// A file system error as one of the cases: the POSIX code is taken from the error itself or from the underlying one (Cocoa wraps it:
    /// `NSCocoaErrorDomain` 513 holds `EACCES` or `EPERM`).
    static func from(_ error: Error) -> BundleRemovalError {
        if let code = posixCode(of: error as NSError) { return .io(code) }
        let ns = error as NSError
        if ns.domain == NSCocoaErrorDomain {
            switch ns.code {
            case NSFileWriteNoPermissionError, NSFileReadNoPermissionError: return .io(EACCES)
            case NSFileWriteVolumeReadOnlyError: return .io(EROFS)
            default: break
            }
        }
        return .other("\(ns.domain) \(ns.code)")
    }

    private static func posixCode(of error: NSError) -> Int32? {
        if error.domain == NSPOSIXErrorDomain { return Int32(truncatingIfNeeded: error.code) }
        if let underlying = error.userInfo[NSUnderlyingErrorKey] as? NSError { return posixCode(of: underlying) }
        return nil
    }
}

enum VcpuCountEditError: Error, Equatable, CustomStringConvertible {
    case notStopped
    case invalidCount
    case notWindowsProfile

    var description: String {
        switch self {
        case .notStopped: return "The machine must be stopped before its CPU cores can be changed."
        case .invalidCount: return "The CPU core count must be 2 or 4."
        case .notWindowsProfile: return "CPU core editing is available only for Windows machines."
        }
    }
}

/// A failure for the screen: a fragment of a sentence in Russian (the title of the catalog entry), the explanation with the action, and the
/// technical part kept apart (the banner and the sheets show the details on request).
struct LibraryFailure: Equatable {
    var text: String
    /// The explanation and the action of the catalog entry.
    var hint: String
    var details: String?

    init(_ error: Error) {
        let presentation: ErrorPresentation
        switch error {
        case let error as BundleRemovalError:
            presentation = .library(error.issue, technical: error.details)
        case let error as CatalogError:
            switch error {
            case .notADirectory(let path), .notFound(let path):
                presentation = .library(LibraryIssue(error), technical: AppLocalization.format("details.path", defaultValue: "Path: %@", arguments: [path]))
            case .limitReached, .indexTooLarge, .unresolvedBookmarkFiles:
                presentation = .library(LibraryIssue(error))
            case .io(let code):
                presentation = .library(LibraryIssue(error), technical: BundleRemovalError.io(code).details)
            }
        default:
            let removal = BundleRemovalError.from(error)
            presentation = .library(removal.issue, technical: removal.details ?? "\(error)")
        }
        text = presentation.fragment
        hint = presentation.message
        details = presentation.details
    }
}

final class LibraryModel: ObservableObject {
    let catalog: Catalog
    let vmhost: VMHostLocation
    private let launcher: MachineLauncher
    private let hostMemoryBytes: UInt64
    /// Opens the machine windows (S11-10); nil in the tests and wherever no window is wanted.
    private weak var windowHost: MachineWindowHost?
    /// Shows `logs/vmhost.log` of a machine (S11-11, "Показать лог"); nil in the tests.
    private let logRevealer: ((URL) -> Void)?

    @Published private(set) var machines: [MachineController] = []
    @Published var selection: String?
    /// The machine whose deletion sheet is open ("Удалить машину…").
    @Published var pendingDelete: MachineController?
    /// A supported stopped test machine to prefill the creation wizard with (never clones a bundle).
    @Published var pendingDuplicate: MachineController?
    /// "Повторить установку": the machine whose installation the sheet repeats.
    @Published var pendingInstallRetry: MachineController?
    /// "Завершить установку" (manual mode): the machine whose installation the sheet finishes.
    @Published var pendingInstallFinish: MachineController?
    /// The stopped Windows machine whose vCPU count is being edited.
    @Published var pendingVcpuEdit: MachineController?
    @Published var pendingSnapshots: MachineController?
    @Published var pendingUSBStorage: MachineController?
    @Published var pendingNetworkEdit: MachineController?
    @Published var pendingAdditionalDisks: MachineController?
    @Published var infoMachine: MachineController?
    @Published var showBannerDetails = false
    /// The wizard "Создать машину…" is open (S11-08b).
    @Published var presentingCreate = false
    /// A line about the library itself (a damaged or newer index, a failed add or delete), not about one machine.
    @Published private(set) var banner: String?
    /// The technical part of the banner (a path, a code): shown on request, never in the headline.
    @Published private(set) var bannerDetails: String?
    /// Entries that share an identity (a copied bundle): shown as a warning, never merged (VM_BUNDLE 8 item 5).
    @Published private(set) var conflictingIDs: Set<String> = []
    /// S11-12: the last level of the memory pressure that the system reported, and whether the user hid the banner for it.
    @Published private(set) var memoryPressure: MemoryPressureLevel = .normal
    @Published private var memoryBannerDismissed = false

    private var observers: [String: AnyCancellable] = [:]
    /// Bundles opened in this run (`--open`, "Открыть…"). They stay in the list until the application closes, whatever the index says:
    /// a new or unwritable index must not make `refresh()` lose a machine that the user just opened.
    private var openedThisRun: [CatalogEntry] = []

    init(
        catalog: Catalog, vmhost: VMHostLocation, launcher: @escaping MachineLauncher = defaultMachineLauncher,
        hostMemoryBytes: UInt64 = ProcessInfo.processInfo.physicalMemory, windowHost: MachineWindowHost? = nil,
        logRevealer: ((URL) -> Void)? = nil
    ) {
        self.catalog = catalog
        self.vmhost = vmhost
        self.launcher = launcher
        self.hostMemoryBytes = hostMemoryBytes
        self.windowHost = windowHost
        self.logRevealer = logRevealer
    }

    var selected: MachineController? {
        guard let selection else { return nil }
        return machines.first { $0.id == selection }
    }

    private func setBanner(_ text: String?, details: String? = nil) {
        banner = text
        bannerDetails = text == nil ? nil : details
    }

    // MARK: loading

    func load() {
        catalog.load()
        setBanner(presentation: Self.banner(for: catalog.warnings))
        rebuild()
    }

    /// "Обновить": re-reads the bundles and asks the VMHost of a running machine once (`QUERY`). Never on a timer.
    func refresh() {
        catalog.load()
        setBanner(presentation: Self.banner(for: catalog.warnings))
        rebuild()
        machines.forEach { $0.refresh() }
    }

    /// Change only `vcpu_count` in a stopped Windows bundle. The store rereads under the bundle lock and preserves unknown keys.
    func updateVcpuCount(for machine: MachineController, to count: Int) throws {
        guard machine.allowsVcpuCountEdit else { throw VcpuCountEditError.notStopped }
        guard BundleConfigLimits.windowsVcpuCounts.contains(count) else { throw VcpuCountEditError.invalidCount }
        let updated = try BundleConfigStore.update(bundle: machine.entry.bundleURL) { config in
            guard config.machineProfile == .windowsX64 else { return false }
            guard config.vcpuCount != count else { return false }
            config.vcpuCount = count
            return true
        }
        guard updated.machineProfile == .windowsX64, updated.vcpuCount == count else { throw VcpuCountEditError.notWindowsProfile }
        catalog.load()
        setBanner(presentation: Self.banner(for: catalog.warnings))
        rebuild()
    }

    /// Change the network mode under the bundle writer lock, preserving all other configuration.
    func updateNetwork(for machine: MachineController, to mode: NetworkMode) throws {
        guard machine.allowsVcpuCountEdit, let identity = machine.config?.identity else { throw VcpuCountEditError.notStopped }
        let updated = try BundleConfigStore.update(bundle: machine.entry.bundleURL) { config in
            guard config.machineProfile == .windowsX64, config.identity == identity else { return false }
            guard config.network != mode else { return false }
            config.network = mode
            return true
        }
        guard updated.machineProfile == .windowsX64, updated.identity == identity, updated.network == mode else {
            throw VcpuCountEditError.notWindowsProfile
        }
        catalog.load()
        setBanner(presentation: Self.banner(for: catalog.warnings))
        rebuild()
    }

    /// The first warning of the catalog, as the words of the catalog of errors (S11-09).
    private static func banner(for warnings: [CatalogWarning]) -> ErrorPresentation? {
        warnings.first.map { ErrorPresentation.library(LibraryIssue($0)) }
    }

    private func setBanner(presentation: ErrorPresentation?) {
        setBanner(presentation?.fullText, details: presentation?.details)
    }

    private static func key(_ url: URL) -> String { url.resolvingSymlinksInPath().path }

    /// The entries of the catalog, then the bundles opened in this run that the catalog (re-read) does not list.
    private var listedEntries: [CatalogEntry] {
        var entries = catalog.entries
        var known = Set(entries.map { Self.key($0.bundleURL) })
        for entry in openedThisRun where !known.contains(Self.key(entry.bundleURL)) && entries.count < CatalogLimits.maxMachines {
            entries.append(entry)
            known.insert(Self.key(entry.bundleURL))
        }
        return entries
    }

    /// The controllers follow the entries of the catalog; a controller that has a session stays (the process exists, whatever the index says).
    private func rebuild() {
        var byID: [String: MachineController] = [:]
        machines.forEach { byID[$0.id] = $0 }
        var next: [MachineController] = []
        let entries = listedEntries
        for entry in entries {
            let status = catalog.status(of: entry)
            if let existing = byID.removeValue(forKey: entry.id) {
                existing.updateStatus(status)
                next.append(existing)
            } else {
                let controller = MachineController(
                    entry: entry, status: status, vmhost: vmhost, launcher: launcher, hostMemoryBytes: hostMemoryBytes)
                controller.windowHost = windowHost
                controller.logRevealer = logRevealer
                next.append(controller)
            }
        }
        for (_, orphan) in byID where orphan.hasSession { next.append(orphan) }
        machines = next
        var groups: [String: [String]] = [:]
        for entry in entries { if let hint = entry.identityHint { groups[hint, default: []].append(entry.id) } }
        conflictingIDs = Set(groups.values.filter { $0.count > 1 }.joined())
        // A change of one row redraws the views that read the selected machine (the "Машина" menu, the toolbar).
        observers = [:]
        for machine in next {
            observers[machine.id] = machine.objectWillChange.sink { [weak self] _ in self?.objectWillChange.send() }
        }
        if let selection, !next.contains(where: { $0.id == selection }) { self.selection = nil }
    }

    // MARK: adding

    /// Whether a directory has the shape of a bundle (VM_BUNDLE section 2): the name ends with `.odvm` (and is not only the suffix) AND
    /// it holds `config.plist` as a regular file, not a link. Only the shape: whether the file is valid is the status of the row.
    static func hasBundleShape(_ url: URL) -> Bool {
        let name = url.lastPathComponent
        guard name.hasSuffix(CatalogLimits.bundleSuffix), name.count > CatalogLimits.bundleSuffix.count else { return false }
        var info = stat()
        guard lstat(url.appendingPathComponent(BundleConfigLimits.fileName).path, &info) == 0 else { return false }
        return (info.st_mode & S_IFMT) == S_IFREG
    }

    /// `--open <bundle>` and "Открыть…": lists the bundle (when it is not listed) and selects it. A directory that has no `.odvm` suffix or
    /// no `config.plist` is refused (nothing is written to the index). A bundle whose `config.plist` is not valid is listed: it is shown as
    /// incompatible or damaged and cannot be started.
    @discardableResult
    func open(bundle: URL) -> Bool {
        let url = bundle.standardizedFileURL
        var info = stat()
        guard stat(url.path, &info) == 0, (info.st_mode & S_IFMT) == S_IFDIR else {
            reportOpenFailure(url, BundleRemovalError.notADirectory)
            return false
        }
        guard Self.hasBundleShape(url) else {
            reportOpenFailure(url, BundleRemovalError.notABundle)
            return false
        }
        do {
            switch try catalog.add(bundle: url) {
            case .added(let entry, let persisted):
                openedThisRun.append(entry)
                if !persisted { setBanner(presentation: Self.notSaved()) }
                rebuild()
                selection = entry.id
            case .alreadyListed(let entry):
                rebuild()
                selection = entry.id
            }
            return true
        } catch {
            // A write that failed after the entry was put into the list in memory: the machine is shown until the application closes.
            if let entry = catalog.entries.first(where: { Self.key($0.bundleURL) == Self.key(url) }) {
                openedThisRun.append(entry)
                let failure = LibraryFailure(error)
                setBanner(presentation: Self.notSaved(technical: [failure.text, failure.details].compactMap { $0 }.joined(separator: "\n")))
                rebuild()
                selection = entry.id
                return true
            }
            reportOpenFailure(url, error)
            return false
        }
    }

    private static func notSaved(technical: String? = nil) -> ErrorPresentation {
        .library(.indexNotSaved, technical: technical)
    }

    private func reportOpenFailure(_ url: URL, _ error: Error) {
        let failure = LibraryFailure(error)
        setBanner(
            AppLocalization.format("library.open.error", defaultValue: "Could not open “%@”: %@.",
                                   arguments: [url.lastPathComponent, failure.text]),
            details: [AppLocalization.format("details.path", defaultValue: "Path: %@", arguments: [url.path]),
                      AppLocalization.format("details.what_to_do", defaultValue: "What to do: %@", arguments: [failure.hint]),
                      failure.details].compactMap { $0 }.joined(separator: "\n"))
    }

    // MARK: deleting

    /// Whether the files of the machine may be deleted from the disk at all: not for a configuration with `disks` (before S9-06).
    static func canDeleteFiles(of machine: MachineController) -> Bool {
        // The profile `windows-x64` is the exception (ADR-0034, D10): its disk is the installation, and keeping 64 GiB for a manual removal
        // would be worse than deleting it with the machine.
        if machine.config?.machineProfile.hasGuest == true { return true }
        return machine.config?.disks.isEmpty ?? true
    }

    /// Removes the machine from the library; with `deleteFiles` also the bundle directory. The files go first: when they cannot be
    /// deleted nothing has changed (an error is thrown). Once the files are gone the deletion has happened: a failure to write the index
    /// afterwards is a line of the banner, not a failed deletion. Only in `stopped` without a session (the table of 7.2).
    func delete(_ machine: MachineController, deleteFiles: Bool) throws {
        guard machine.allows(.delete) else { throw BundleRemovalError.notStopped }
        if deleteFiles {
            guard Self.canDeleteFiles(of: machine) else { throw BundleRemovalError.unsupportedDurability }
        }
        var persisted = false
        var filesDeleted = false
        var indexFailure: Error?
        do {
            persisted = try catalog.remove(machine.entry, deleteFiles: deleteFiles) {
                if deleteFiles {
                    try Self.removeBundleFiles(at: machine.entry.bundleURL)
                    filesDeleted = true
                }
            }
        } catch {
            // For delete-with-files, only an error from the index write after the callback completed may be
            // reported as a completed filesystem deletion. Catalog membership can be stale when this row is
            // retained from `openedThisRun`, so it cannot distinguish a callback failure from a write failure.
            if deleteFiles && !filesDeleted { throw error }
            // A write error happens after Catalog has removed the entry in memory; earlier failures leave it listed. In particular, a
            // missing entry is not success while the current in-memory catalog still has the row.
            guard !catalog.entries.contains(where: { $0.id == machine.id }) else { throw error }
            if let catalogError = error as? CatalogError, case .notFound = catalogError {
                guard !deleteFiles || filesDeleted else { throw error }
            } else {
                indexFailure = error
            }
        }
        guard !catalog.entries.contains(where: { $0.id == machine.id }) else { throw CatalogError.notFound(machine.id) }
        openedThisRun.removeAll { Self.key($0.bundleURL) == Self.key(machine.entry.bundleURL) }
        if pendingDelete?.id == machine.id { pendingDelete = nil }
        rebuild()
        if let indexFailure {
            let failure = LibraryFailure(indexFailure)
            let done = AppLocalization.string(deleteFiles ? "library.files_deleted" : "library.machine_unlisted",
                                              defaultValue: deleteFiles ? "Machine files removed" : "Machine removed from the list")
            setBanner(
                AppLocalization.format("library.remove.partial_failure", defaultValue: "%@, but %@. It may appear again next time.",
                                       arguments: [done, failure.text]),
                details: [AppLocalization.format("details.what_to_do", defaultValue: "What to do: %@", arguments: [failure.hint]),
                          failure.details].compactMap { $0 }.joined(separator: "\n"))
        } else if !persisted {
            let done = AppLocalization.string(deleteFiles ? "library.files_deleted" : "library.machine_unlisted",
                                              defaultValue: deleteFiles ? "Machine files removed" : "Machine removed from the list")
            setBanner(
                AppLocalization.format("library.remove.index_failure", defaultValue: "%@, but the list change was not saved. The entry may reappear next time.",
                                       arguments: [done]),
                details: AppLocalization.string("library.remove.index_details",
                                                defaultValue: "Library.plist was saved by a newer app version; update Open Desktop."))
        }
    }

    /// Deletes the directory of a bundle. Refuses a link, a non-directory, a directory that is not a bundle (VM_BUNDLE section 2: suffix
    /// `.odvm` and a regular `config.plist`) and a bundle whose lock is held. A directory that is gone is a success of this step.
    static func removeBundleFiles(at url: URL) throws {
        var info = stat()
        guard lstat(url.path, &info) == 0 else {
            if errno == ENOENT { return } // nothing to delete
            throw BundleRemovalError.io(errno)
        }
        guard (info.st_mode & S_IFMT) == S_IFDIR else { throw BundleRemovalError.notADirectory }
        guard hasBundleShape(url) else { throw BundleRemovalError.notABundle }
        if BundleWriterLock.probeFailure(bundle: url) == .busy { throw BundleRemovalError.inUse }
        do {
            try FileManager.default.removeItem(at: url)
        } catch {
            var after = stat()
            if lstat(url.path, &after) != 0, errno == ENOENT { return } // it is gone anyway
            throw BundleRemovalError.from(error)
        }
    }

    func reportFailure(_ text: String, details: String? = nil) { setBanner(text, details: details) }

    func dismissBanner() { setBanner(nil) }

    // MARK: memory pressure (S11-12)

    /// A report of the system. A new level shows the banner again; the application stops nothing by itself.
    func setMemoryPressure(_ level: MemoryPressureLevel) {
        guard level != memoryPressure else { return }
        memoryPressure = level
        memoryBannerDismissed = false
    }

    /// The banner for the memory pressure: the explanation and the offer to stop machines that are not needed.
    var memoryBanner: ErrorPresentation? {
        MemoryBanner.presentation(
            level: memoryPressure, hasLiveMachines: machines.contains { $0.hasSession }, dismissed: memoryBannerDismissed)
    }

    func dismissMemoryBanner() { memoryBannerDismissed = true }
}
