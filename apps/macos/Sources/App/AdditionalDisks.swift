import AppKit
import Darwin
import Foundation
import ODLocalization
import ODShared
import SwiftUI

struct AdditionalDisk: Identifiable {
    let name: String
    let size: UInt64
    let device: dev_t
    let inode: ino_t
    let attached: Bool
    var available: Bool = true
    var slot: Int? = nil
    var id: String { name }
}

struct AdditionalDisksState {
    let disks: [AdditionalDisk]
    let pendingRestore: Bool
    let attachedCount: Int
}

enum AdditionalDiskError: Error, LocalizedError {
    case unavailable, invalidName, invalidSize, limit, exists, changed, attached, pendingRestore, io(Int32), incomplete
    var errorDescription: String? {
        let fallback: String
        switch self {
        case .unavailable: fallback = "The stopped Windows machine or its configuration is unavailable."
        case .invalidName: fallback = "Use 1–64 lowercase ASCII letters, digits, underscores or hyphens."
        case .invalidSize: fallback = "Choose a whole number from 1 to 1023 GiB."
        case .limit: fallback = "At most three additional disks may be attached."
        case .exists: fallback = "A file with that name already exists."
        case .changed: fallback = "The disk or configuration changed. Refresh and try again."
        case .attached: fallback = "Disconnect the disk before deleting its file."
        case .pendingRestore: fallback = "Finish the pending snapshot restore before changing disks."
        case .io: fallback = "The disk operation failed. Check permissions and free space."
        case .incomplete: fallback = "The operation failed. A new disk file may remain in the disks folder; inspect it before retrying."
        }
        return AppLocalization.string("disks.error.\(key)", defaultValue: fallback)
    }
    private var key: String {
        switch self {
        case .unavailable: return "unavailable"; case .invalidName: return "invalid_name"; case .invalidSize: return "invalid_size"
        case .limit: return "limit"; case .exists: return "exists"; case .changed: return "changed"; case .attached: return "attached"
        case .pendingRestore: return "pending"; case .io: return "io"; case .incomplete: return "incomplete"
        }
    }
}

/// All mutations are performed under the bundle writer lock. File access is relative to pinned,
/// no-follow directory descriptors; a failed config commit never causes an ambiguous file deletion.
enum AdditionalDiskStore {
    private final class Directories {
        let bundle: URL
        let root: Int32
        let disks: Int32
        init(_ bundle: URL) throws {
            self.bundle = bundle
            root = open(bundle.path, O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
            guard root >= 0 else { throw AdditionalDiskError.io(errno) }
            let child = openat(root, "disks", O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
            guard child >= 0 else { let e = errno; close(root); throw AdditionalDiskError.io(e) }
            disks = child
            do { try checkIdentity() } catch { close(disks); close(root); throw error }
        }
        deinit { close(disks); close(root) }
        func checkIdentity() throws {
            var opened = stat(), path = stat(), child = stat(), childPath = stat(), config = stat()
            guard fstat(root, &opened) == 0, lstat(bundle.path, &path) == 0,
                  (path.st_mode & S_IFMT) == S_IFDIR, opened.st_dev == path.st_dev, opened.st_ino == path.st_ino,
                  opened.st_uid == geteuid(), opened.st_mode & 0o022 == 0,
                  fstat(disks, &child) == 0, fstatat(root, "disks", &childPath, AT_SYMLINK_NOFOLLOW) == 0,
                  (childPath.st_mode & S_IFMT) == S_IFDIR, child.st_dev == childPath.st_dev, child.st_ino == childPath.st_ino,
                  child.st_uid == geteuid(), child.st_mode & 0o022 == 0,
                  fstatat(root, "config.plist", &config, AT_SYMLINK_NOFOLLOW) == 0,
                  (config.st_mode & S_IFMT) == S_IFREG, config.st_nlink == 1 else { throw AdditionalDiskError.changed }
        }
        func pending() throws -> Bool {
            let directory = openat(root, "snapshots", O_RDONLY | O_CLOEXEC | O_DIRECTORY | O_NOFOLLOW)
            if directory < 0 { if errno == ENOENT { return false }; throw AdditionalDiskError.io(errno) }
            defer { close(directory) }
            var info = stat()
            if fstatat(directory, "restore-pending", &info, AT_SYMLINK_NOFOLLOW) == 0 { return true }
            if errno == ENOENT { return false }
            throw AdditionalDiskError.io(errno)
        }
        func systemIdentity() throws -> stat {
            var info = stat()
            guard fstatat(disks, "system.raw", &info, AT_SYMLINK_NOFOLLOW) == 0,
                  (info.st_mode & S_IFMT) == S_IFREG else { throw AdditionalDiskError.unavailable }
            return info
        }
        private func openFile(_ name: String) throws -> (Int32, AdditionalDisk) {
            guard BundleConfigLimits.isWindowsDataDiskName(name) else { throw AdditionalDiskError.invalidName }
            let fd = openat(disks, name, O_RDWR | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
            guard fd >= 0 else { throw AdditionalDiskError.io(errno) }
            var info = stat(), path = stat()
            let system: stat
            do { system = try systemIdentity() } catch { close(fd); throw error }
            let locked: Int32 = flock(fd, LOCK_EX | LOCK_NB)
            guard locked == 0, fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG, info.st_nlink == 1,
                  info.st_uid == geteuid(), !(info.st_dev == system.st_dev && info.st_ino == system.st_ino),
                  info.st_size >= 1_073_741_824, info.st_size <= 1023 * 1_073_741_824, info.st_size % 512 == 0,
                  fstatat(disks, name, &path, AT_SYMLINK_NOFOLLOW) == 0,
                  path.st_dev == info.st_dev, path.st_ino == info.st_ino, path.st_nlink == 1 else {
                close(fd); throw AdditionalDiskError.changed
            }
            return (fd, AdditionalDisk(name: name, size: UInt64(info.st_size), device: info.st_dev, inode: info.st_ino, attached: false))
        }
        func file(_ name: String) throws -> AdditionalDisk {
            let (fd, item) = try openFile(name)
            close(fd)
            return item
        }
        func remove(_ disk: AdditionalDisk) throws {
            let (fd, current) = try openFile(disk.name)
            defer { close(fd) }
            guard current.device == disk.device, current.inode == disk.inode, current.size == disk.size else { throw AdditionalDiskError.changed }
            try checkIdentity()
            guard unlinkat(disks, disk.name, 0) == 0 else { throw AdditionalDiskError.io(errno) }
        }
    }
    private static func names(_ config: BundleConfig) -> [String] {
        config.disks.compactMap { disk in
            if case .inBundle(let name) = disk.location { return name }
            return nil
        }
    }
    private static func validate(_ config: BundleConfig, identity: String) throws {
        guard config.machineProfile == .windowsX64, config.identity == identity else { throw AdditionalDiskError.unavailable }
    }
    static func slugName(_ slug: String) -> String? {
        let name = "data-\(slug).raw"
        return BundleConfigLimits.isWindowsDataDiskName(name) ? name : nil
    }
    static func list(bundle: URL, identity: String) throws -> AdditionalDisksState {
        var output: AdditionalDisksState?
        _ = try BundleConfigStore.withLockedConfig(bundle: bundle, body: { config in
            try validate(config, identity: identity)
            let directory = try Directories(bundle)
            let configured = Array(names(config).dropFirst())
            let attached = Set(configured)
            let listed = try FileManager.default.contentsOfDirectory(atPath: bundle.appendingPathComponent("disks").path)
            var disks: [AdditionalDisk] = []
            for (offset, name) in configured.enumerated() {
                if let item = try? directory.file(name) {
                    disks.append(AdditionalDisk(name: name, size: item.size, device: item.device, inode: item.inode,
                                                attached: true, slot: offset + 1))
                } else {
                    disks.append(AdditionalDisk(name: name, size: 0, device: 0, inode: 0,
                                                attached: true, available: false, slot: offset + 1))
                }
            }
            for name in listed.sorted() where BundleConfigLimits.isWindowsDataDiskName(name) && !attached.contains(name) {
                if let item = try? directory.file(name) { disks.append(item) }
            }
            try directory.checkIdentity()
            output = AdditionalDisksState(disks: disks, pendingRestore: try directory.pending(), attachedCount: attached.count)
            return false
        }, onWriteFailure: { _ in })
        guard let output else { throw AdditionalDiskError.unavailable }
        return output
    }
    static func attach(bundle: URL, identity: String, disk: AdditionalDisk) throws {
        _ = try BundleConfigStore.withLockedConfig(bundle: bundle, body: { config in
            try validate(config, identity: identity)
            let directory = try Directories(bundle)
            guard try !directory.pending() else { throw AdditionalDiskError.pendingRestore }
            guard config.disks.count < 4 else { throw AdditionalDiskError.limit }
            guard !names(config).contains(disk.name) else { throw AdditionalDiskError.changed }
            let current = try directory.file(disk.name)
            guard current.device == disk.device, current.inode == disk.inode, current.size == disk.size else { throw AdditionalDiskError.changed }
            try directory.checkIdentity()
            config.disks.append(BundleDisk(location: .inBundle(name: disk.name)))
            return true
        }, onWriteFailure: { _ in })
    }
    static func attachExisting(bundle: URL, identity: String, name: String) throws {
        guard BundleConfigLimits.isWindowsDataDiskName(name) else { throw AdditionalDiskError.invalidName }
        let current = try list(bundle: bundle, identity: identity)
        guard let disk = current.disks.first(where: { $0.name == name && !$0.attached }) else { throw AdditionalDiskError.changed }
        try attach(bundle: bundle, identity: identity, disk: disk)
    }
    static func detach(bundle: URL, identity: String, disk: AdditionalDisk) throws {
        _ = try BundleConfigStore.withLockedConfig(bundle: bundle, body: { config in
            try validate(config, identity: identity)
            let directory = try Directories(bundle)
            guard try !directory.pending() else { throw AdditionalDiskError.pendingRestore }
            guard let index = names(config).firstIndex(of: disk.name), index > 0 else { throw AdditionalDiskError.changed }
            try directory.checkIdentity()
            config.disks.remove(at: index)
            return true
        }, onWriteFailure: { _ in })
    }
    static func delete(bundle: URL, identity: String, disk: AdditionalDisk) throws {
        _ = try BundleConfigStore.withLockedConfig(bundle: bundle, body: { config in
            try validate(config, identity: identity)
            let directory = try Directories(bundle)
            guard try !directory.pending() else { throw AdditionalDiskError.pendingRestore }
            guard !names(config).contains(disk.name) else { throw AdditionalDiskError.attached }
            try directory.remove(disk)
            return false
        }, onWriteFailure: { _ in })
    }
    static func create(bundle: URL, identity: String, slug: String, gib: Int) throws {
        guard let name = slugName(slug) else { throw AdditionalDiskError.invalidName }
        guard (1...1023).contains(gib) else { throw AdditionalDiskError.invalidSize }
        var created: AdditionalDisk?
        var pinned: Directories?
        var rollbackFailed = false
        do {
            _ = try BundleConfigStore.withLockedConfig(bundle: bundle, body: { config in
                try validate(config, identity: identity)
                let directory = try Directories(bundle); pinned = directory
                guard try !directory.pending() else { throw AdditionalDiskError.pendingRestore }
                guard config.disks.count < 4 else { throw AdditionalDiskError.limit }
                guard !names(config).contains(name) else { throw AdditionalDiskError.exists }
                _ = try directory.systemIdentity()
                let fd = openat(directory.disks, name, O_RDWR | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, 0o600)
                guard fd >= 0 else { throw errno == EEXIST ? AdditionalDiskError.exists : AdditionalDiskError.io(errno) }
                defer { close(fd) }
                var info = stat()
                guard fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG, info.st_nlink == 1 else {
                    // Leave a file we cannot identify; never remove an unknown replacement.
                    throw AdditionalDiskError.incomplete
                }
                let original = AdditionalDisk(name: name, size: 0, device: info.st_dev, inode: info.st_ino, attached: false)
                created = original
                if ftruncate(fd, off_t(gib) * 1_073_741_824) != 0 {
                    let code = errno
                    var after = stat()
                    if fstatat(directory.disks, name, &after, AT_SYMLINK_NOFOLLOW) == 0,
                       after.st_dev == original.device, after.st_ino == original.inode, after.st_nlink == 1 {
                        if unlinkat(directory.disks, name, 0) != 0 { throw AdditionalDiskError.incomplete }
                        created = nil
                    } else { throw AdditionalDiskError.incomplete }
                    throw AdditionalDiskError.io(code)
                }
                let actual = try directory.file(name)
                guard actual.device == original.device, actual.inode == original.inode,
                      actual.size == UInt64(gib) * 1_073_741_824 else { throw AdditionalDiskError.incomplete }
                created = actual
                try directory.checkIdentity()
                config.disks.append(BundleDisk(location: .inBundle(name: name)))
                return true
            }, onWriteFailure: { _ in
                guard let disk = created, let directory = pinned else { return }
                // A rename may have committed even when an error was reported; only remove after
                // re-reading a valid config which proves that this exact file is not attached.
                guard case .valid(let current) = BundleConfigCodec.read(bundle: bundle), current.identity == identity,
                      !names(current).contains(disk.name), (try? directory.pending()) == false else { rollbackFailed = true; return }
                do { try directory.remove(disk); created = nil } catch { rollbackFailed = true }
            })
        } catch {
            if rollbackFailed || created != nil { throw AdditionalDiskError.incomplete }
            throw error
        }
    }
}

struct AdditionalDisksSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var state: AdditionalDisksState?
    @State private var failure: String?
    @State private var name = ""
    @State private var size = "16"
    @State private var deleting: AdditionalDisk?
    @State private var waiting = false

    private func tr(_ key: String, _ fallback: String) -> String { AppLocalization.string(key, defaultValue: fallback) }
    private var directory: URL { machine.entry.bundleURL.appendingPathComponent("disks", isDirectory: true) }
    private var canEdit: Bool { machine.allowsVcpuCountEdit && state?.pendingRestore == false }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("\(tr("disks.title", "NVMe disks")) — \(machine.displayName)").font(.title3.bold())
                Text(tr("disks.scope", "Additional disks are connected only when the installed system starts. They are not included in snapshots and are not rolled back when a snapshot is restored."))
                    .font(.callout).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
                Text("disks/system.raw — \(tr("disks.system", "System disk (cannot be changed here)"))")
                if state?.pendingRestore == true { Text(tr("disks.pending", "Complete the pending snapshot restore before changing disks.")).foregroundColor(.orange) }
                if let failure { Text(failure).foregroundColor(.red).textSelection(.enabled) }
                if machine.requestInFlight { ProgressView().controlSize(.small) }
                if let state, state.disks.isEmpty { Text(tr("disks.empty", "No additional disk files." )).foregroundColor(.secondary) }
                if let state {
                    ForEach(state.disks) { disk in
                        VStack(alignment: .leading, spacing: 6) {
                            Text(disk.name).textSelection(.enabled)
                            if disk.available {
                                Text(gibSize(disk.size))
                                    .font(.caption).foregroundColor(.secondary)
                            } else {
                                Text(tr("disks.missing", "File unavailable or invalid; disconnect it to start the machine."))
                                    .font(.caption).foregroundColor(.orange)
                            }
                            HStack {
                                if disk.attached {
                                    Text("\(tr("disks.attached", "Attached")) · NVMe \(disk.slot ?? 0)").font(.caption)
                                    Button(tr("disks.disconnect", "Disconnect")) { perform { try AdditionalDiskStore.detach(bundle: $0, identity: $1, disk: disk) } }
                                        .disabled(!canEdit)
                                } else {
                                    Button(tr("disks.attach", "Attach")) { perform { try AdditionalDiskStore.attach(bundle: $0, identity: $1, disk: disk) } }
                                        .disabled(!canEdit || state.attachedCount >= 3)
                                    Button(tr("disks.delete", "Delete file…"), role: .destructive) { deleting = disk }
                                        .disabled(!canEdit)
                                }
                            }.buttonStyle(.borderless)
                        }.padding(.vertical, 4)
                    }
                }
                Divider()
                Text(tr("disks.create", "Create an additional disk")).font(.headline)
                Text(tr("disks.name_label", "Name (1–64 lowercase ASCII letters, digits, _ or -)"))
                    .font(.caption).foregroundColor(.secondary)
                TextField(tr("disks.slug", "Name (lowercase letters, digits, _ or -)"), text: $name)
                Text(tr("disks.size_label", "Size in GiB (1–1023)"))
                    .font(.caption).foregroundColor(.secondary)
                HStack {
                    TextField(tr("disks.size", "Size in GiB"), text: $size).frame(width: 100)
                    Button(tr("disks.create_button", "Create and attach")) {
                        guard let gib = Int(size) else { return }
                        let slug = name
                        perform { try AdditionalDiskStore.create(bundle: $0, identity: $1, slug: slug, gib: gib) }
                    }.disabled(!canEdit || (state?.attachedCount ?? 3) >= 3 || AdditionalDiskStore.slugName(name) == nil || !(1...1023).contains(Int(size) ?? 0))
                }
                Text(directory.path).font(.caption).foregroundColor(.secondary).textSelection(.enabled)
                HStack {
                    Button(tr("disks.finder", "Open disks folder")) { NSWorkspace.shared.open(directory) }
                    Button(tr("disks.choose", "Choose existing RAW…")) { chooseExisting() }
                        .disabled(!canEdit || (state?.attachedCount ?? 3) >= 3)
                }
                HStack {
                    Button(tr("disks.refresh", "Refresh")) { reload() }.disabled(!machine.allowsVcpuCountEdit)
                    Spacer()
                    Button(tr("disks.close", "Close")) { dismiss() }.keyboardShortcut(.cancelAction)
                }
            }.padding(20).frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(width: 650).frame(minHeight: 450, idealHeight: 550, maxHeight: 700)
        .onAppear { if machine.requestInFlight { waiting = true } else { reload() } }
        .onChange(of: machine.requestInFlight) { _, busy in
            if !busy && waiting { waiting = false; reload() }
        }
        .alert(tr("disks.confirm_delete", "Delete disk file?"), isPresented: Binding(
            get: { deleting != nil }, set: { if !$0 { deleting = nil } }), presenting: deleting) { disk in
                Button(tr("disks.delete_confirm", "Delete file"), role: .destructive) {
                    perform { try AdditionalDiskStore.delete(bundle: $0, identity: $1, disk: disk) }
                }
                Button(tr("disks.cancel", "Cancel"), role: .cancel) {}
            } message: { disk in
                Text("\(disk.name) · \(gibSize(disk.size))\n\n\(tr("disks.delete_warning", "The disk file and all data in it will be permanently deleted."))")
            }
    }
    private func reload(preserveFailure: Bool = false) {
        guard machine.allowsVcpuCountEdit else { return }
        machine.performDiskOperation({ try AdditionalDiskStore.list(bundle: $0, identity: $1) }) { result in
            switch result {
            case .success(let value): state = value; if !preserveFailure { failure = nil }
            case .failure(let error): state = nil; failure = error.localizedDescription
            }
        }
    }
    private func perform(_ action: @escaping (URL, String) throws -> Void) {
        guard canEdit else { return }
        machine.performDiskOperation(action) { result in
            if case .failure(let error) = result { failure = error.localizedDescription }
            else { failure = nil; name = ""; model.refresh() }
            reload(preserveFailure: failure != nil)
        }
    }
    private func gibSize(_ bytes: UInt64) -> String {
        let formatter = NumberFormatter()
        formatter.numberStyle = .decimal
        formatter.locale = AppLocalization.locale
        formatter.maximumFractionDigits = 2
        let amount = formatter.string(from: NSNumber(value: Double(bytes) / 1_073_741_824)) ?? "?"
        return "\(amount) \(tr("disks.gib", "GiB"))"
    }
    private func chooseExisting() {
        let panel = NSOpenPanel()
        panel.directoryURL = directory; panel.canChooseFiles = true; panel.canChooseDirectories = false; panel.allowsMultipleSelection = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        guard url.deletingLastPathComponent().standardizedFileURL == directory.standardizedFileURL,
              BundleConfigLimits.isWindowsDataDiskName(url.lastPathComponent) else {
            failure = tr("disks.choose_invalid", "Choose an unattached data-<name>.raw file in this machine’s disks folder."); return
        }
        let name = url.lastPathComponent
        perform { bundle, identity in
            // The file may have been added in Finder after the sheet was opened. List under
            // the bundle lock and let attach independently revalidate the same inode and size.
            try AdditionalDiskStore.attachExisting(bundle: bundle, identity: identity, name: name)
        }
    }
}
