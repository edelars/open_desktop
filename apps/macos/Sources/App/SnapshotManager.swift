import CryptoKit
import Darwin
import Foundation
import ODShared
import ODLocalization
import SwiftUI

struct SnapshotItem: Decodable, Identifiable {
    let id: String
    let name: String
    let created: Int64
    let size: UInt64
}

struct SnapshotResult: Decodable {
    let event: String
    let ok: Bool
    let snapshots: [SnapshotItem]?
    let pendingRestore: String?
    let error: SnapshotError?
    let warnings: [String]?
    enum CodingKeys: String, CodingKey { case event, ok, snapshots, error, warnings; case pendingRestore = "pending_restore" }
}

struct SnapshotError: Error, Decodable, LocalizedError {
    let code: String
    let message: String
    var errorDescription: String? {
        let fallback: String
        switch code {
        case "busy": fallback = "The machine is in use. Stop it and try again."
        case "config_changed": fallback = "The machine configuration changed. Refresh the library and try again."
        case "snapshot_invalid": fallback = "The snapshot is invalid or damaged."
        case "snapshot_unsupported": fallback = "Snapshots are not supported for this machine or storage."
        case "restore_pending": fallback = "A restore is pending. Refresh and retry that restore."
        case "invalid_argument": fallback = "The snapshot request is invalid."
        default: fallback = "The snapshot operation failed."
        }
        return "\(AppLocalization.string("snapshot.error.\(code)", defaultValue: fallback)) (\(code): \(message))"
    }
}

enum SnapshotAction {
    case list, create(String), rename(String, String), delete(String), restore(String)

    var arguments: [String] {
        switch self {
        case .list: return ["--action", "list"]
        case .create(let name): return ["--action", "create", "--name-hex", Self.hex(name)]
        case .rename(let id, let name): return ["--action", "rename", "--id", id, "--name-hex", Self.hex(name)]
        case .delete(let id): return ["--action", "delete", "--id", id]
        case .restore(let id): return ["--action", "restore", "--id", id]
        }
    }
    private static func hex(_ name: String) -> String { name.utf8.map { String(format: "%02x", $0) }.joined() }
    static func canRestore(snapshotID: String, pendingRestore: String?) -> Bool {
        pendingRestore == nil || pendingRestore == snapshotID
    }
    static func validName(_ input: String) -> String? {
        let value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...128).contains(value.utf8.count), value.unicodeScalars.allSatisfy({ !CharacterSet.controlCharacters.contains($0) }) else { return nil }
        return value
    }
}

enum SnapshotRunner {
    static func run(executable: URL, bundle: URL, identity: String, action: SnapshotAction) throws -> SnapshotResult {
        let fd = Darwin.open(bundle.appendingPathComponent(BundleConfigLimits.fileName).path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
        guard fd >= 0 else { throw SnapshotError(code: "config_changed", message: "Cannot open configuration") }
        defer { Darwin.close(fd) }
        var statbuf = stat()
        guard fstat(fd, &statbuf) == 0, (statbuf.st_mode & S_IFMT) == S_IFREG,
              statbuf.st_size >= 0, statbuf.st_size <= off_t(BundleConfigLimits.maxFileBytes) else {
            throw SnapshotError(code: "config_changed", message: "Invalid configuration file")
        }
        var data = Data(), buffer = [UInt8](repeating: 0, count: 65536)
        while data.count <= BundleConfigLimits.maxFileBytes {
            let count = Darwin.read(fd, &buffer, buffer.count)
            if count < 0 && errno == EINTR { continue }
            guard count >= 0 else { throw SnapshotError(code: "config_changed", message: "Cannot read configuration") }
            if count == 0 { break }
            data.append(contentsOf: buffer.prefix(count))
        }
        guard case .valid(let config) = BundleConfigCodec.parse(data: data), config.identity == identity,
              config.machineProfile == .windowsX64 else {
            throw SnapshotError(code: "config_changed", message: "Configuration changed; refresh the library")
        }
        let digest = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        let process = Process(), output = Pipe()
        process.executableURL = executable
        process.arguments = ["--offline-snapshot", "--bundle", bundle.path, "--identity", identity,
                             "--config-sha256", digest] + action.arguments
        process.standardOutput = output
        process.standardError = FileHandle.nullDevice
        try process.run()
        // Drain while the helper runs; bound output so a broken helper cannot exhaust the UI process.
        var bytes = Data()
        while true {
            let chunk = output.fileHandleForReading.readData(ofLength: 65536)
            if chunk.isEmpty { break }
            bytes.append(chunk)
            if bytes.count > 4 * 1024 * 1024 { process.terminate(); break }
        }
        process.waitUntilExit()
        guard bytes.count <= 4 * 1024 * 1024, let text = String(data: bytes, encoding: .utf8),
              text.hasSuffix("\n"), !text.dropLast().contains("\n"),
              let result = try? JSONDecoder().decode(SnapshotResult.self, from: Data(text.dropLast().utf8)),
              result.event == "result" else {
            throw SnapshotError(code: "io_error", message: "Invalid snapshot helper response")
        }
        if !result.ok { throw result.error ?? SnapshotError(code: "io_error", message: "Snapshot operation failed") }
        guard process.terminationStatus == 0, result.snapshots != nil else {
            throw SnapshotError(code: "io_error", message: "Snapshot helper failed")
        }
        return result
    }
}

struct SnapshotSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @Environment(\.dismiss) private var dismiss
    @State private var snapshots: [SnapshotItem] = []
    @State private var selectedID: String?
    @State private var pending: String?
    @State private var warnings = false
    @State private var loaded = false
    @State private var waitingForPreviousOperation = false
    @State private var name = ""
    @State private var renameID: String?
    @State private var showEditor = false
    @State private var confirmRestore: SnapshotItem?
    @State private var confirmDelete: SnapshotItem?
    @State private var failure: String?
    @State private var notice: String?

    private func tr(_ key: String, _ fallback: String) -> String { AppLocalization.string(key, defaultValue: fallback) }
    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: DesktopStyle.gap) {
                    HStack(alignment: .firstTextBaseline) {
                        Text(tr("snapshot.heading", "Snapshots")).font(.title2.bold())
                        Spacer(minLength: 8)
                        MachineStatusBadge(state: machine.runState)
                    }
                    Text(machine.displayName).font(.headline).fixedSize(horizontal: false, vertical: true)
                    if let installStatus = machine.installStatus {
                        Label(installStatus.text, systemImage: "shippingbox")
                            .font(.caption).foregroundStyle(DesktopStyle.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("snapshot-install-status")
                    }
                    Text(tr("snapshot.explanation", "Cold snapshots capture disk, firmware, TPM and installation state. RAM and CPU state are excluded; VM configuration stays unchanged. APFS is required. Snapshots may contain sensitive TPM and installation media data, including passwords."))
                        .font(.callout).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true)
                    if !machine.allowsSnapshots {
                        Label(tr("sheet.snapshot.stopped", "Snapshots are available only for a stopped Windows machine with no operation in progress."), systemImage: "pause.circle")
                            .font(.caption).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("snapshot-unavailable")
                    }
                    if warnings { Label(tr("snapshot.incomplete", "Some snapshot entries are invalid or belong to another machine; this list may be incomplete."), systemImage: "exclamationmark.triangle.fill").foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true) }
                    if let pending {
                        Label(tr("snapshot.pending", "A restore was interrupted. Only retrying that restore is available; confirm it again."), systemImage: "arrow.uturn.backward.circle")
                            .foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                        Text(pending).font(.caption).textSelection(.enabled)
                    }
                    if let notice { Label(notice, systemImage: "checkmark.circle").foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true) }
                    if let failure { Label(failure, systemImage: "exclamationmark.circle.fill").foregroundStyle(.red).textSelection(.enabled).fixedSize(horizontal: false, vertical: true) }
                    if machine.requestInFlight {
                        ProgressView(tr("sheet.snapshot.working", "Working…")).controlSize(.small).accessibilityIdentifier("snapshot-working")
                    }
                    HStack {
                        Text(loaded ? AppLocalization.format("sheet.snapshot.count", defaultValue: "%ld snapshots", arguments: [snapshots.count]) : tr("sheet.snapshot.loading", "Loading snapshots…"))
                            .font(.subheadline.weight(.semibold)).foregroundStyle(DesktopStyle.secondary)
                        Spacer()
                        Button { showEditor = true; renameID = nil; name = "" } label: {
                            Label(tr("sheet.snapshot.new", "New snapshot"), systemImage: "plus")
                        }
                        .buttonStyle(.borderedProminent).tint(DesktopStyle.blue)
                        .disabled(!loaded || !machine.allowsSnapshots || pending != nil || machine.requestInFlight)
                        .accessibilityIdentifier("snapshot-new")
                    }
                    if loaded && snapshots.isEmpty {
                        VStack(spacing: 8) {
                            Image(systemName: "clock.arrow.circlepath").font(.title2).foregroundStyle(DesktopStyle.bright)
                            Text(tr("snapshot.empty", "No snapshots yet.")).font(.body.weight(.semibold))
                            Text(tr("sheet.snapshot.empty_hint", "Create a snapshot to save this machine’s current disk and firmware state."))
                                .font(.caption).foregroundStyle(DesktopStyle.secondary).multilineTextAlignment(.center)
                        }
                        .frame(maxWidth: .infinity, minHeight: 100).padding(.vertical, 8)
                    } else if !snapshots.isEmpty {
                        ScrollView {
                            VStack(spacing: 8) {
                                ForEach(snapshots) { item in
                                    Button { selectedID = item.id } label: {
                                        HStack(alignment: .top, spacing: DesktopStyle.gap * 0.6) {
                                            Image(systemName: selectedID == item.id ? "checkmark.circle.fill" : "clock.arrow.circlepath")
                                                .foregroundStyle(selectedID == item.id ? DesktopStyle.blue : DesktopStyle.secondary).accessibilityHidden(true)
                                            VStack(alignment: .leading, spacing: 4) {
                                                Text(item.name).font(.body.weight(.semibold)).fixedSize(horizontal: false, vertical: true).multilineTextAlignment(.leading)
                                                Text("\(Date(timeIntervalSince1970: Double(item.created)).formatted(date: .abbreviated, time: .shortened)) · \(tr("snapshot.logical_size", "Logical size")): \(ByteCountFormatter.string(fromByteCount: Int64(clamping: item.size), countStyle: .file))")
                                                    .font(.caption).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true).multilineTextAlignment(.leading)
                                            }
                                            Spacer(minLength: 0)
                                        }
                                        .frame(maxWidth: .infinity, alignment: .leading).padding(DesktopStyle.gap * 0.75)
                                        .background(selectedID == item.id ? DesktopStyle.selection : DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
                                        .overlay(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius).stroke(DesktopStyle.line, lineWidth: 1))
                                        .contentShape(RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
                                    }
                                    .buttonStyle(.plain)
                                    .accessibilityLabel("\(item.name), \(Date(timeIntervalSince1970: Double(item.created)).formatted()), \(ByteCountFormatter.string(fromByteCount: Int64(clamping: item.size), countStyle: .file))")
                                    .accessibilityAddTraits(selectedID == item.id ? .isSelected : [])
                                }
                            }.frame(maxWidth: .infinity, alignment: .leading)
                        }
                        .frame(maxHeight: 220)
                        .accessibilityIdentifier("snapshot-list")
                    }
                    if let item = snapshots.first(where: { $0.id == selectedID }) {
                        HStack {
                            Button(tr("snapshot.restore", "Restore…")) { confirmRestore = item }
                                .disabled(!loaded || !machine.allowsSnapshots || !SnapshotAction.canRestore(snapshotID: item.id, pendingRestore: pending))
                            Button(tr("snapshot.rename", "Rename")) { renameID = item.id; name = item.name; showEditor = true }
                                .disabled(!loaded || !machine.allowsSnapshots || pending != nil)
                            Button(tr("snapshot.delete", "Delete…"), role: .destructive) { confirmDelete = item }
                                .disabled(!loaded || !machine.allowsSnapshots || pending != nil)
                        }.buttonStyle(.bordered)
                    }
                    if showEditor {
                        VStack(alignment: .leading, spacing: 8) {
                            TextField(tr("snapshot.name", "Snapshot name"), text: $name)
                                .accessibilityIdentifier("snapshot-name").disabled(machine.requestInFlight)
                            if SnapshotAction.validName(name) == nil {
                                Text(tr("snapshot.name_hint", "Enter a name of 1–128 UTF-8 bytes without control characters."))
                                    .font(.caption).foregroundStyle(DesktopStyle.secondary)
                            }
                            HStack {
                                Button(renameID == nil ? tr("snapshot.create", "Create") : tr("snapshot.save", "Save name")) {
                                    guard let value = SnapshotAction.validName(name) else { return }
                                    let action: SnapshotAction = renameID.map { .rename($0, value) } ?? .create(value)
                                    perform(action)
                                }
                                .keyboardShortcut(.defaultAction)
                                .disabled(!loaded || !machine.allowsSnapshots || pending != nil || SnapshotAction.validName(name) == nil)
                                Button(tr("snapshot.cancel", "Cancel")) { showEditor = false; renameID = nil; name = "" }
                                    .keyboardShortcut(.cancelAction)
                            }
                        }
                        .padding(DesktopStyle.gap * 0.75)
                        .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.buttonRadius))
                    }
                }
                .padding(DesktopStyle.gap * 1.5).frame(maxWidth: .infinity, alignment: .leading)
            }
            Divider().overlay(DesktopStyle.line)
            HStack {
                Button(tr("snapshot.refresh", "Refresh")) { perform(.list) }.disabled(!machine.allowsSnapshots || machine.requestInFlight)
                    .accessibilityIdentifier("snapshot-refresh")
                Spacer()
                Button(tr("snapshot.close", "Close")) { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal, DesktopStyle.gap * 1.5).padding(.vertical, DesktopStyle.gap * 0.75)
        }
        .background(DesktopStyle.background)
        .frame(minWidth: 320, idealWidth: 560, maxWidth: 640, minHeight: 300, idealHeight: 520, maxHeight: 680)
        .task {
            if machine.requestInFlight { waitingForPreviousOperation = true }
            else {
                await Task.yield()
                perform(.list)
            }
        }
        .onChange(of: machine.requestInFlight) { _, inFlight in
            if !inFlight && waitingForPreviousOperation {
                waitingForPreviousOperation = false
                perform(.list)
            }
        }
        .alert(tr("snapshot.confirm_restore_title", "Restore snapshot?"), isPresented: Binding(
            get: { confirmRestore != nil }, set: { if !$0 { confirmRestore = nil } }), presenting: confirmRestore) { item in
                Button(tr("snapshot.restore_confirm", "Restore"), role: .destructive) { perform(.restore(item.id)) }
                Button(tr("snapshot.cancel", "Cancel"), role: .cancel) {}
            } message: { item in
                Text("\(item.name) · \(Date(timeIntervalSince1970: Double(item.created)).formatted())\n\n\(tr("snapshot.restore_warning", "Current system disk and installation changes will be lost. Firmware and TPM state will roll back, which may affect encrypted data and credentials. Additional NVMe disks are not restored."))")
            }
        .alert(tr("snapshot.confirm_delete_title", "Delete snapshot?"), isPresented: Binding(
            get: { confirmDelete != nil }, set: { if !$0 { confirmDelete = nil } }), presenting: confirmDelete) { item in
                Button(tr("snapshot.delete_confirm", "Delete"), role: .destructive) { perform(.delete(item.id)) }
                Button(tr("snapshot.cancel", "Cancel"), role: .cancel) {}
            } message: { item in Text(item.name) }
    }
    private func apply(_ value: SnapshotResult) {
        snapshots = value.snapshots ?? []
        pending = value.pendingRestore
        if let pending, snapshots.contains(where: { $0.id == pending }) { selectedID = pending }
        if let selectedID, !snapshots.contains(where: { $0.id == selectedID }) { self.selectedID = nil }
        if self.selectedID == nil { self.selectedID = snapshots.first?.id }
        warnings = !(value.warnings ?? []).isEmpty
        loaded = true
        if let renameID, !snapshots.contains(where: { $0.id == renameID }) { self.renameID = nil }
    }
    private func perform(_ action: SnapshotAction) {
        guard machine.allowsSnapshots else { return }
        loaded = false
        machine.performSnapshot(action) { result in
            switch result {
            case .success(let value):
                apply(value)
                failure = nil
                switch action {
                                case .create, .rename:
                                    renameID = nil
                                    name = ""
                                    showEditor = false
                default: break
                }
                if case .restore = action { notice = tr("snapshot.restored", "Snapshot restored.") } else { notice = nil }
                model.refresh()
            case .failure(let error):
                failure = error.localizedDescription
                notice = nil
                if case .list = action { model.refresh(); return }
                // A failed mutation may have left a restore journal. Reload before enabling any further mutation.
                machine.performSnapshot(.list) { refreshed in
                    if case .success(let value) = refreshed {
                        apply(value)
                    }
                    model.refresh()
                }
            }
        }
    }
}
