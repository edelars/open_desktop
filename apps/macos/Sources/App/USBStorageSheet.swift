import AppKit
import Darwin
import DiskArbitration
import ODLocalization
import SwiftUI

struct USBStorageSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var channel: USBStorageChannel
    @Environment(\.dismiss) private var dismiss
    @State private var selectedImage: URL?
    @State private var selectedDisk: USBPhysicalCandidate?
    @State private var disks: [USBPhysicalCandidate] = []
    @State private var pendingLease: USBPhysicalLease?
    @State private var error: String?
    @State private var writable = false
    @State private var pendingWrite = false
    @State private var pendingGeneration: UUID?
    @State private var imageIdentity: USBImageIdentity?

    private func tr(_ key: String, _ fallback: String) -> String { AppLocalization.string(key, defaultValue: fallback) }
    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: DesktopStyle.gap) {
                HStack(alignment: .firstTextBaseline) {
                    Text(tr("usb.title", "USB storage")).font(.title2.bold())
                    Spacer(minLength: 8)
                    MachineStatusBadge(state: machine.runState)
                }
                Text(machine.displayName).font(.headline).fixedSize(horizontal: false, vertical: true)
                Text(tr("usb.readonly", "Connect one USB disk or raw image to the running Windows machine. Read-only is the default."))
                    .font(.callout).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true)
                Label(status, systemImage: channel.state == .attached ? "externaldrive.connected.to.line.below" : "cable.connector")
                    .foregroundStyle(channel.state == .failed ? .red : DesktopStyle.secondary)
                    .fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("usb-channel-status")
                if channel.state == .attaching || channel.state == .detaching || channel.acquisitionInFlight {
                    ProgressView(tr("sheet.usb.working", "Working…")).controlSize(.small).accessibilityIdentifier("usb-working")
                }
                if machine.runState != .running && channel.state != .attached && channel.state != .failed {
                    Label(tr("sheet.usb.not_running", "Start Windows to connect storage."), systemImage: "info.circle")
                        .font(.caption).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true)
                }
                if let error { Label(error, systemImage: "exclamationmark.circle.fill").foregroundStyle(.red).textSelection(.enabled).fixedSize(horizontal: false, vertical: true).accessibilityIdentifier("usb-error") }
                if channel.state == .attached {
                    if channel.writable {
                        Label(tr("usb.eject_warning", "First safely eject the device in Windows. Forcing a stop or disconnect during writes can lose or corrupt data."), systemImage: "exclamationmark.triangle.fill")
                            .font(.callout).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("usb-safe-eject-warning")
                    } else { Button(tr("usb.detach", "Disconnect")) { channel.detach() } }
                } else {
                    Toggle(tr("usb.write_opt_in", "Allow Windows to write to the next device"), isOn: $writable)
                        .disabled(channel.state != .ready || channel.acquisitionInFlight)
                    Button(tr("usb.image", "Choose raw image…")) { chooseImage() }
                        .disabled(channel.state != .ready || channel.acquisitionInFlight || machine.runState != .running || machine.requestInFlight)
                    if disks.isEmpty {
                        VStack(spacing: DesktopStyle.gap * 0.5) {
                            Image(systemName: "externaldrive")
                                .font(.title2)
                                .foregroundStyle(DesktopStyle.secondary)
                                .accessibilityHidden(true)
                            Text(tr("usb.no_disks", "No eligible external USB disks found."))
                                .font(.callout.weight(.medium))
                                .multilineTextAlignment(.center)
                            Text(tr("sheet.usb.refresh_hint", "Connect an external USB drive, then refresh the list."))
                                .font(.caption)
                                .foregroundStyle(DesktopStyle.secondary)
                                .multilineTextAlignment(.center)
                        }
                        .frame(maxWidth: .infinity, minHeight: 72)
                    } else {
                        ForEach(disks) { disk in
                            Button {
                                pendingGeneration = channel.bootGeneration
                                pendingWrite = writable; writable = false; selectedDisk = disk
                            } label: {
                                HStack(alignment: .top, spacing: DesktopStyle.gap) {
                                    Image(systemName: "externaldrive").foregroundStyle(DesktopStyle.blue).accessibilityHidden(true)
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(disk.name).font(.body.weight(.semibold)).fixedSize(horizontal: false, vertical: true)
                                        Text("\(disk.bsd) · \(ByteCountFormatter.string(fromByteCount: Int64(clamping: disk.size), countStyle: .file))")
                                            .font(.caption).foregroundStyle(DesktopStyle.secondary).fixedSize(horizontal: false, vertical: true)
                                    }
                                    Spacer(minLength: 0)
                                    Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(DesktopStyle.secondary).accessibilityHidden(true)
                                }
                                .frame(maxWidth: .infinity, alignment: .leading).padding(DesktopStyle.gap)
                                .background(DesktopStyle.surface, in: RoundedRectangle(cornerRadius: DesktopStyle.radius))
                                .overlay(RoundedRectangle(cornerRadius: DesktopStyle.radius).stroke(DesktopStyle.line, lineWidth: 1))
                                .contentShape(RoundedRectangle(cornerRadius: DesktopStyle.radius))
                            }
                            .buttonStyle(.plain)
                            .accessibilityLabel("\(disk.name), BSD \(disk.bsd), \(ByteCountFormatter.string(fromByteCount: Int64(clamping: disk.size), countStyle: .file))")
                            .disabled(channel.state != .ready || channel.acquisitionInFlight || machine.runState != .running || machine.requestInFlight)
                        }
                    }
                    Button { refreshDisks() } label: { Label(tr("usb.refresh", "Refresh devices"), systemImage: "arrow.clockwise") }
                        .disabled(channel.state != .ready || channel.acquisitionInFlight)
                        .accessibilityIdentifier("usb-refresh")
                }
                }
                .padding(DesktopStyle.gap * 1.5).frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: .infinity)
            Divider().overlay(DesktopStyle.line)
            HStack { Spacer(); Button(tr("usb.close", "Close")) { dismiss() }.keyboardShortcut(.cancelAction).accessibilityIdentifier("usb-close") }
                .padding(.horizontal, DesktopStyle.gap * 1.5).padding(.vertical, DesktopStyle.gap * 0.75)
        }
        .background(DesktopStyle.background)
        .frame(minWidth: 320, idealWidth: 460, maxWidth: 520, minHeight: 240, idealHeight: 420, maxHeight: 620)
        .task {
            await Task.yield()
            guard !Task.isCancelled else { return }
            refreshDisks()
        }
        .onChange(of: channel.bootGeneration) { _, _ in
            writable = false; pendingWrite = false; pendingGeneration = nil
            selectedDisk = nil; selectedImage = nil
        }
        .alert(tr("usb.disk_confirm_title", "Connect this external USB disk?"), isPresented: Binding(
            get: { selectedDisk != nil }, set: { if !$0 { selectedDisk = nil } }), presenting: selectedDisk) { disk in
                if pendingWrite {
                    Button(tr("usb.connect_write", "Connect with write access"), role: .destructive) { openDisk(disk) }
                } else { Button(tr("usb.connect", "Connect read-only")) { openDisk(disk) } }
                Button(tr("usb.cancel", "Cancel"), role: .cancel) {}
            } message: { disk in
                Text("\(disk.name) (\(disk.bsd)) · \(ByteCountFormatter.string(fromByteCount: Int64(clamping: disk.size), countStyle: .file))\n\n\(pendingWrite ? tr("usb.disk_write_warning", "Windows can change or erase this disk. Its volumes will be unmounted from the Mac.") : tr("usb.disk_read_warning", "The disk's volumes will be unmounted from the Mac. Windows can read the disk."))")
            }
        .alert(tr("usb.confirm_title", "Connect this image?"), isPresented: Binding(
            get: { selectedImage != nil }, set: { if !$0 { selectedImage = nil } }), presenting: selectedImage) { url in
                if pendingWrite {
                    Button(tr("usb.connect_write", "Connect with write access"), role: .destructive) { openImage(url) }
                } else { Button(tr("usb.connect", "Connect read-only")) { openImage(url) } }
                Button(tr("usb.cancel", "Cancel"), role: .cancel) {}
            } message: { url in
                Text("\(url.lastPathComponent) · \(imageSize(url))\n\n\(pendingWrite ? tr("usb.write_warning", "Windows can change or erase this image. Do not use it in another application while connected; the host lock is advisory.") : tr("usb.image_warning", "Windows can read this image. Changes made to it by other applications may affect what Windows reads."))")
            }
    }
    private var status: String {
        switch channel.state {
        case .waiting: return tr("usb.waiting", "Waiting for the Windows USB channel…")
        case .ready: return channel.lastError == nil ? tr("usb.ready", "No storage connected.") : tr("usb.failed", "The operation failed. You can try again.")
        case .attaching: return tr("usb.attaching", "Connecting…")
        case .attached:
            let mode = channel.writable ? tr("usb.mode_write", "read and write") : tr("usb.mode_read", "read-only")
            return "\(tr("usb.connected", "Connected")): \(channel.deviceName ?? "") · \(mode)"
        case .detaching: return tr("usb.detaching", "Disconnecting…")
        case .failed:
            return machine.runState == .stopped
                ? tr("sheet.usb.not_running", "Start Windows to connect storage.")
                : tr("usb.channel_failed", "USB channel closed or failed. Stop the machine before retrying.")
        }
    }
    private func refreshDisks() {
        guard let session = DASessionCreate(kCFAllocatorDefault) else { disks = []; return }
        disks = USBPhysicalDiscovery.candidates(session: session, bundle: machine.entry.bundleURL)
    }
    private func openDisk(_ disk: USBPhysicalCandidate) {
        let write = pendingWrite; pendingWrite = false
        guard let generation = pendingGeneration, generation == channel.bootGeneration,
              channel.state == .ready, machine.runState == .running, !machine.requestInFlight,
              machine.usbStorage === channel, let lease = USBPhysicalLease(candidate: disk, bundle: machine.entry.bundleURL, writable: write),
              channel.reserveAcquisition(generation: generation) else {
            error = tr("usb.failed", "The operation failed. You can try again."); return
        }
        pendingLease = lease
        lease.begin { result in
            pendingLease = nil
            switch result {
            case .failure(let failure):
                channel.endAcquisition()
                lease.release(remount: false)
                if let issue = failure as? USBPhysicalError, case .rollbackFailed = issue {
                    error = tr("usb.rollback_failed", "The disk could not be returned to the Mac. Check its volumes in Disk Utility.")
                } else {
                    error = tr("usb.disk_failed", "Could not safely claim or unmount this disk. Check its volumes and access permissions.")
                }
            case .success(let descriptor):
                guard channel.canCommitAcquisition(generation: generation, isRunning: machine.runState == .running && !machine.requestInFlight,
                                                   isCurrentChannel: machine.usbStorage === channel) else {
                    Darwin.close(descriptor)
                    lease.rollbackBeforeSend { restored in
                        channel.endAcquisition()
                        error = restored ? tr("usb.failed", "The operation failed. You can try again.") :
                            tr("usb.rollback_failed", "The disk could not be returned to the Mac. Check its volumes in Disk Utility.")
                    }
                    return
                }
                channel.endAcquisition()
                if channel.attach(fd: descriptor, name: disk.name, sector: disk.sector, generation: generation, writable: write,
                                  onRelease: { normal in
                                      if normal {
                                          channel.beginRecovery()
                                          lease.rollbackBeforeSend { restored in
                                              channel.endAcquisition()
                                              if !restored {
                                                  error = tr("usb.rollback_failed", "The disk could not be returned to the Mac. Check its volumes in Disk Utility.")
                                              }
                                          }
                                      } else { lease.release(remount: false) }
                                  }) {
                    error = nil
                } else { error = tr("usb.failed", "The operation failed. You can try again.") }
            }
        }
    }
    private func chooseImage() {
        guard let generation = channel.bootGeneration else { return }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true; panel.canChooseDirectories = false; panel.allowsMultipleSelection = false
        if panel.runModal() == .OK, let url = panel.url {
            pendingWrite = writable; writable = false; pendingGeneration = generation
            guard generation == channel.bootGeneration, let identity = USBImageIdentity.read(url) else {
                pendingWrite = false; error = tr("usb.invalid_image", "Choose an ordinary raw image outside a VM bundle, with a size divisible by 512 bytes."); return
            }
            imageIdentity = identity; selectedImage = url
        }
    }
    private func imageSize(_ url: URL) -> String {
        guard let size = try? url.resourceValues(forKeys: [.fileSizeKey]).fileSize else { return "?" }
        return ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file)
    }
    private func openImage(_ url: URL) {
        let requestedWrite = pendingWrite
        pendingWrite = false
        guard let generation = pendingGeneration, generation == channel.bootGeneration,
              channel.state == .ready, !channel.acquisitionInFlight, machine.runState == .running,
              !machine.requestInFlight, machine.usbStorage === channel, let expected = imageIdentity, USBImageIdentity.read(url) == expected else {
            error = tr("usb.invalid_image", "Choose an ordinary raw image outside a VM bundle, with a size divisible by 512 bytes."); return
        }
        let fd = Darwin.open(url.path, (requestedWrite ? O_RDWR : O_RDONLY) | O_EXLOCK | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK)
        var info = stat()
        guard fd >= 0, fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG,
              info.st_nlink == 1, USBImageIdentity.matches(info, expected), USBImageIdentity.read(url) == expected else {
            if fd >= 0 { Darwin.close(fd) }
            error = tr("usb.invalid_image", "Choose an ordinary raw image outside a VM bundle, with a size divisible by 512 bytes."); return
        }
        error = nil
        if !channel.attach(fd: fd, name: url.lastPathComponent, sector: 512, generation: generation, writable: requestedWrite) {
            error = tr("usb.failed", "The operation failed. You can try again.")
        }
    }
}

/// Snapshot file identity before confirmation and again after the exclusive open.
struct USBImageIdentity: Equatable {
    let device: dev_t
    let inode: ino_t
    let size: off_t
    static func matches(_ st: stat, _ expected: USBImageIdentity) -> Bool {
        st.st_dev == expected.device && st.st_ino == expected.inode && st.st_size == expected.size
    }
    static func read(_ url: URL) -> USBImageIdentity? {
        guard url.isFileURL, url.pathExtension.lowercased() == "raw",
              url.standardizedFileURL.path == url.resolvingSymlinksInPath().path,
              !url.pathComponents.contains(where: { $0.lowercased().hasSuffix(".odvm") || $0.lowercased() == "snapshots" }) else { return nil }
        var parent = url.deletingLastPathComponent()
        while parent.path != "/" {
            if FileManager.default.fileExists(atPath: parent.appendingPathComponent("config.plist").path) { return nil }
            parent.deleteLastPathComponent()
        }
        var info = stat()
        guard lstat(url.path, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG,
              info.st_nlink == 1, info.st_size > 0, info.st_size % 512 == 0 else { return nil }
        return USBImageIdentity(device: info.st_dev, inode: info.st_ino, size: info.st_size)
    }
}
