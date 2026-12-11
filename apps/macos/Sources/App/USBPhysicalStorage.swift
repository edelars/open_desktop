import Darwin
import DiskArbitration
import Foundation
import IOKit

/// Identity is a registry generation, not just the recyclable /dev/diskN name.
struct USBPhysicalCandidate: Identifiable, Equatable {
    let bsd: String
    let registryID: UInt64
    let name: String
    let size: UInt64
    let sector: UInt16
    var id: UInt64 { registryID }
}

struct USBVolumeSnapshot: Equatable {
    let bsd: String
    let registryID: UInt64
    let mounted: Bool
}

/// Restrict this first slice to simple physical USB media. APFS/CoreStorage/RAID and unknown
/// partition types are refused rather than guessed. Enumeration reads registry metadata only.
enum USBPhysicalDiscovery {
    static let simpleContents: Set<String> = ["GUID_partition_scheme", "FDisk_partition_scheme", "EFI", "Microsoft Basic Data", "Microsoft Reserved", "Windows_NTFS", "DOS_FAT_12", "DOS_FAT_16", "DOS_FAT_32", "ExFAT", "Apple_HFS"]
    static func accepts(whole: Bool, internalDisk: Bool?, transport: String?, content: String?, sector: UInt64, size: UInt64) -> Bool {
        whole && internalDisk == false && transport?.uppercased() == "USB" &&
            (sector == 512 || sector == 4096) && size > 0 && size % sector == 0 &&
            (content == nil || simpleContents.contains(content!))
    }
    static func description(_ disk: DADisk) -> NSDictionary? { DADiskCopyDescription(disk) as NSDictionary? }
    static func bsd(_ disk: DADisk) -> String? { DADiskGetBSDName(disk).map { String(cString: $0) } }
    static func wholeName(_ disk: DADisk) -> String? { DADiskCopyWholeDisk(disk).flatMap(bsd) }

    static func media(_ session: DASession) -> [(DADisk, UInt64)]? {
        guard let matching = IOServiceMatching("IOMedia") else { return nil }
        var iterator: io_iterator_t = 0
        guard IOServiceGetMatchingServices(kIOMainPortDefault, matching, &iterator) == KERN_SUCCESS else { return nil }
        defer { IOObjectRelease(iterator) }
        var result: [(DADisk, UInt64)] = []
        while true {
            let entry = IOIteratorNext(iterator)
            if entry == 0 { break }
            var identity: UInt64 = 0
            if IORegistryEntryGetRegistryEntryID(entry, &identity) == KERN_SUCCESS,
               let disk = DADiskCreateFromIOMedia(kCFAllocatorDefault, session, entry) {
                result.append((disk, identity))
            }
            IOObjectRelease(entry)
            if result.count > 4096 { return nil }
        }
        return result
    }
    static func candidate(_ disk: DADisk, registryID: UInt64) -> USBPhysicalCandidate? {
        guard let d = description(disk), let bsd = bsd(disk), bsd.hasPrefix("disk"),
              bsd.dropFirst(4).allSatisfy({ $0.isASCII && $0.isNumber }), bsd.count > 4,
              let whole = d[kDADiskDescriptionMediaWholeKey] as? Bool,
              let size = (d[kDADiskDescriptionMediaSizeKey] as? NSNumber)?.uint64Value,
              let sector = (d[kDADiskDescriptionMediaBlockSizeKey] as? NSNumber)?.uint64Value,
              accepts(whole: whole, internalDisk: d[kDADiskDescriptionDeviceInternalKey] as? Bool,
                      transport: d[kDADiskDescriptionDeviceProtocolKey] as? String,
                      content: d[kDADiskDescriptionMediaContentKey] as? String, sector: sector, size: size) else { return nil }
        let name = (d[kDADiskDescriptionDeviceModelKey] as? String) ?? bsd
        return USBPhysicalCandidate(bsd: bsd, registryID: registryID, name: name, size: size, sector: UInt16(sector))
    }
    static func candidates(session: DASession, bundle: URL) -> [USBPhysicalCandidate] {
        guard let all = media(session), let protected = protectedDisks(session: session, paths: ["/", bundle.path, Bundle.main.bundlePath]) else { return [] }
        return all.compactMap { disk, identity in
            guard let candidate = candidate(disk, registryID: identity), !protected.contains(candidate.bsd), !DADiskIsClaimed(disk),
                  partitionsSafe(all, whole: candidate.bsd, requireUnmounted: false) else { return nil }
            return candidate
        }
    }
    static func partitionsSafe(_ media: [(DADisk, UInt64)], whole: String, requireUnmounted: Bool) -> Bool {
        var found = false
        for (disk, _) in media where wholeName(disk) == whole {
            found = true
            guard let d = description(disk) else { return false }
            let content = d[kDADiskDescriptionMediaContentKey] as? String
            if (d[kDADiskDescriptionMediaWholeKey] as? Bool) != true && content == nil { return false }
            if let content, !simpleContents.contains(content) { return false }
            if requireUnmounted && d[kDADiskDescriptionVolumePathKey] != nil { return false }
        }
        return found
    }
    /// Return only previously mounted, now unmounted volume generations; nil on ambiguity.
    static func rollbackIDs(original: [USBVolumeSnapshot], current: [USBVolumeSnapshot]) -> [UInt64]? {
        var result: [UInt64] = []
        for volume in original where volume.mounted {
            let matches = current.filter { $0.registryID == volume.registryID && $0.bsd == volume.bsd }
            guard matches.count == 1 else { return nil }
            if !matches[0].mounted { result.append(volume.registryID) }
        }
        return result
    }
    static func protectedDisks(session: DASession, paths: [String]) -> Set<String>? {
        var result = Set<String>()
        for path in paths {
            var info = statfs()
            guard statfs(path, &info) == 0 else { return nil }
            let mount = withUnsafePointer(to: &info.f_mntonname) { pointer in
                pointer.withMemoryRebound(to: CChar.self, capacity: Int(MNAMELEN)) { String(cString: $0) }
            }
            guard let disk = DADiskCreateFromVolumePath(kCFAllocatorDefault, session, URL(fileURLWithPath: mount) as CFURL),
                  let d = description(disk), let internalDisk = d[kDADiskDescriptionDeviceInternalKey] as? Bool else { return nil }
            if internalDisk { continue }
            // Virtual/APFS stacks can span physical disks; do not claim any when backing is ambiguous.
            if (d[kDADiskDescriptionVolumeKindKey] as? String)?.lowercased() == "apfs" { return nil }
            guard let name = wholeName(disk) else { return nil }
            result.insert(name)
        }
        return result
    }
}

enum USBPhysicalError: Error { case unavailable, rollbackFailed }

/// Lives through DA callbacks and, after a successful open, through the peer's close acknowledgement.
final class USBPhysicalLease {
    let session: DASession
    let disk: DADisk
    let candidate: USBPhysicalCandidate
    let bundle: URL
    let writable: Bool
    var completion: ((Result<Int32, Error>) -> Void)?
    private var claimed = false
    private var unmountAttempted = false
    private var originalMounted: [USBVolumeSnapshot] = []
    private var rollbackRemaining: [DADisk] = []
    private var rollbackFailed = false
    private var rollbackCompletion: ((Bool) -> Void)?
    private final class ApprovalContext {
        let bsd: String
        var active = true
        init(_ bsd: String) { self.bsd = bsd }
    }
    private var approvalContext: UnsafeMutableRawPointer?
    private var retiredApprovalContext: UnsafeMutableRawPointer?
    private var pendingKeepAlive: USBPhysicalLease?

    init?(candidate: USBPhysicalCandidate, bundle: URL, writable: Bool) {
        guard let session = DASessionCreate(kCFAllocatorDefault),
              let disk = DADiskCreateFromBSDName(kCFAllocatorDefault, session, candidate.bsd) else { return nil }
        self.session = session; self.disk = disk; self.candidate = candidate; self.bundle = bundle; self.writable = writable
        DASessionSetDispatchQueue(session, .main)
    }
    deinit { release(remount: false) }
    func begin(_ done: @escaping (Result<Int32, Error>) -> Void) {
        completion = done
        pendingKeepAlive = self
        guard USBPhysicalDiscovery.candidates(session: session, bundle: bundle).contains(candidate),
              let media = USBPhysicalDiscovery.media(session) else { finish(nil); return }
        for (volume, registryID) in media where USBPhysicalDiscovery.wholeName(volume) == candidate.bsd {
            guard let description = USBPhysicalDiscovery.description(volume) else { finish(nil); return }
            if description[kDADiskDescriptionVolumePathKey] != nil {
                guard let name = USBPhysicalDiscovery.bsd(volume) else { finish(nil); return }
                originalMounted.append(USBVolumeSnapshot(bsd: name, registryID: registryID, mounted: true))
            }
        }
        let context = Unmanaged.passUnretained(self).toOpaque()
        let approval = Unmanaged.passRetained(ApprovalContext(candidate.bsd)).toOpaque()
        approvalContext = approval
        DARegisterDiskMountApprovalCallback(session, nil, { disk, context in
            guard let context else { return nil }
            let guardState = Unmanaged<ApprovalContext>.fromOpaque(context).takeUnretainedValue()
            guard guardState.active, USBPhysicalDiscovery.wholeName(disk) == guardState.bsd else { return nil }
            return Unmanaged.passRetained(DADissenterCreate(kCFAllocatorDefault, DAReturn(kDAReturnExclusiveAccess), nil))
        }, approval)
        DADiskClaim(disk, DADiskClaimOptions(kDADiskClaimOptionDefault), { _, _ in
            Unmanaged.passRetained(DADissenterCreate(kCFAllocatorDefault, DAReturn(kDAReturnExclusiveAccess), nil))
        }, context, { _, dissenter, context in
            guard let context else { return }
            let lease = Unmanaged<USBPhysicalLease>.fromOpaque(context).takeUnretainedValue()
            guard dissenter == nil else { lease.finish(nil); return }
            lease.claimed = true
            lease.unmountAttempted = true
            DADiskUnmount(lease.disk, DADiskUnmountOptions(kDADiskUnmountOptionWhole), { _, dissenter, context in
                guard let context else { return }
                let lease = Unmanaged<USBPhysicalLease>.fromOpaque(context).takeUnretainedValue()
                guard dissenter == nil else { lease.finish(nil); return }
                lease.openAfterUnmount()
            }, context)
        }, context)
    }
    private func openAfterUnmount() {
        guard DADiskIsClaimed(disk), let all = USBPhysicalDiscovery.media(session),
              let match = all.first(where: { $0.1 == candidate.registryID }),
              USBPhysicalDiscovery.candidate(match.0, registryID: match.1) == candidate,
              let protected = USBPhysicalDiscovery.protectedDisks(session: session, paths: ["/", bundle.path, Bundle.main.bundlePath]),
              !protected.contains(candidate.bsd), USBPhysicalDiscovery.partitionsSafe(all, whole: candidate.bsd, requireUnmounted: true) else { finish(nil); return }
        let path = "/dev/r" + candidate.bsd
        let descriptor = Darwin.open(path, (writable ? O_RDWR : O_RDONLY) | O_EXLOCK | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
        var opened = stat(), current = stat()
        guard descriptor >= 0, fstat(descriptor, &opened) == 0, (opened.st_mode & S_IFMT) == S_IFCHR,
              lstat(path, &current) == 0, (current.st_mode & S_IFMT) == S_IFCHR, opened.st_rdev == current.st_rdev,
              DADiskIsClaimed(disk), let again = USBPhysicalDiscovery.media(session),
              let matching = again.first(where: { $0.1 == candidate.registryID }),
              USBPhysicalDiscovery.candidate(matching.0, registryID: matching.1) == candidate,
              USBPhysicalDiscovery.partitionsSafe(again, whole: candidate.bsd, requireUnmounted: true) else {
            if descriptor >= 0 { Darwin.close(descriptor) }; finish(nil); return
        }
        finish(descriptor)
    }
    private func finish(_ descriptor: Int32?) {
        if let descriptor {
            let done = completion; completion = nil
            done?(.success(descriptor)); pendingKeepAlive = nil
        } else if unmountAttempted {
            rollbackBeforeSend { [self] restored in
                let done = completion; completion = nil
                done?(.failure(restored ? USBPhysicalError.unavailable : USBPhysicalError.rollbackFailed))
                pendingKeepAlive = nil
            }
        } else {
            let done = completion; completion = nil
            done?(.failure(USBPhysicalError.unavailable)); pendingKeepAlive = nil
        }
    }

    /// The FD was never sent (or was closed before sending). Restore only the exact volumes
    /// that were mounted before unmount, and only if every registry generation still matches.
    func rollbackBeforeSend(_ done: @escaping (Bool) -> Void) {
        pendingKeepAlive = self
        guard unmountAttempted else { release(remount: false); done(true); pendingKeepAlive = nil; return }
        unmountAttempted = false
        guard let media = USBPhysicalDiscovery.media(session),
              let whole = media.first(where: { $0.1 == candidate.registryID }),
              USBPhysicalDiscovery.candidate(whole.0, registryID: whole.1) == candidate else {
            release(remount: false); done(false); pendingKeepAlive = nil; return
        }
        var current: [USBVolumeSnapshot] = []
        for (volume, registryID) in media where USBPhysicalDiscovery.wholeName(volume) == candidate.bsd {
            guard let name = USBPhysicalDiscovery.bsd(volume), let description = USBPhysicalDiscovery.description(volume) else {
                release(remount: false); done(false); pendingKeepAlive = nil; return
            }
            current.append(USBVolumeSnapshot(bsd: name, registryID: registryID,
                                             mounted: description[kDADiskDescriptionVolumePathKey] != nil))
        }
        guard let ids = USBPhysicalDiscovery.rollbackIDs(original: originalMounted, current: current) else {
            release(remount: false); done(false); pendingKeepAlive = nil; return
        }
        let toMount = ids.compactMap { id in media.first(where: { $0.1 == id })?.0 }
        guard toMount.count == ids.count else { release(remount: false); done(false); pendingKeepAlive = nil; return }
        // Permit the original volumes to mount; retain the scheduled session until callbacks end.
        disableMountGuard()
        if claimed { DADiskUnclaim(disk); claimed = false }
        rollbackRemaining = toMount; rollbackFailed = false; rollbackCompletion = done
        mountNextOriginal()
    }
    private func mountNextOriginal() {
        guard !rollbackRemaining.isEmpty else {
            let done = rollbackCompletion; rollbackCompletion = nil
            unscheduleApproval()
            done?(!rollbackFailed); pendingKeepAlive = nil
            return
        }
        let volume = rollbackRemaining.removeFirst()
        // Recheck the whole disk immediately before each asynchronous mount request.
        guard let media = USBPhysicalDiscovery.media(session),
              let whole = media.first(where: { $0.1 == candidate.registryID }),
              USBPhysicalDiscovery.candidate(whole.0, registryID: whole.1) == candidate,
              let name = USBPhysicalDiscovery.bsd(volume),
              let original = originalMounted.first(where: { $0.bsd == name }),
              media.contains(where: { $0.1 == original.registryID && USBPhysicalDiscovery.bsd($0.0) == name && USBPhysicalDiscovery.wholeName($0.0) == candidate.bsd }) else {
            rollbackFailed = true; rollbackRemaining.removeAll(); mountNextOriginal(); return
        }
        DADiskMount(volume, nil, DADiskMountOptions(kDADiskMountOptionDefault), { _, dissenter, context in
            guard let context else { return }
            let lease = Unmanaged<USBPhysicalLease>.fromOpaque(context).takeUnretainedValue()
            if dissenter != nil { lease.rollbackFailed = true }
            lease.mountNextOriginal()
        }, Unmanaged.passUnretained(self).toOpaque())
    }
    private func disableMountGuard() {
        if let context = approvalContext {
            approvalContext = nil
            Unmanaged<ApprovalContext>.fromOpaque(context).takeUnretainedValue().active = false
            retiredApprovalContext = context
        }
    }
    private func unscheduleApproval() {
        DASessionSetDispatchQueue(session, nil)
        if let context = retiredApprovalContext {
            retiredApprovalContext = nil
            // Keep context alive past callbacks already queued on the main queue.
            DispatchQueue.main.async { Unmanaged<ApprovalContext>.fromOpaque(context).release() }
        }
    }
    func release(remount: Bool) {
        disableMountGuard()
        if claimed { DADiskUnclaim(disk); claimed = false }
        if remount { DADiskMount(disk, nil, DADiskMountOptions(kDADiskMountOptionWhole), nil, nil) }
        unscheduleApproval()
    }
}
