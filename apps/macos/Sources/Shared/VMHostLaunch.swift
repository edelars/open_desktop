import Darwin
import Foundation

// Shared VMHost launch code (control v1 launcher and the S10-07 display viewer):
// socketpair with SO_NOSIGPIPE on both ends, posix_spawn with the VMHost end duplicated
// onto descriptor 3, child wait and the stop policy SIGTERM -> up to 500 ms -> SIGKILL -> reap
// (protocols/control/CONTROL_PROTOCOL_V1.md "EOF, teardown and failures").

enum VMHostLaunchError: Error, CustomStringConvertible {
    case socketPair
    case spawnFailed
    case waitFailed

    var description: String {
        switch self {
        case .socketPair: return "could not create or configure control socketpair"
        case .spawnFailed: return "could not start VMHost helper"
        case .waitFailed: return "could not collect VMHost exit status"
        }
    }
}

public enum VMHostLaunch {
    // Darwin socketpair has no atomic CLOEXEC flag. Keep VMHost spawns outside the interval
    // in which a newly-created bootstrap pair has not yet had CLOEXEC applied.
    private static let bootstrapSpawnLock = NSLock()
    #if DEBUG
    static var bootstrapPairCreatedHook: ((Int32, Int32) -> Void)?
    #endif
    /// The VMHost end is always descriptor 3 in the child.
    static let childSocketFD: Int32 = 3
    /// S10-16 (INPUT_TRANSPORT_V1.md 2.2): the VMHost end of the separate input socketpair is descriptor 4 (`--input-fd 4`).
    static let childInputFD: Int32 = 4
    /// S11-06: the VMHost end of the frame-transport socketpair of control v2 is descriptor 5 (`--display-fd 5`, CONTROL_PROTOCOL_V2.md 1).
    static let childDisplayFD: Int32 = 5
    /// S10-10: benchmark-only presentation acknowledgement sidecar; never part of ODFT/control wire.
    static let childBenchmarkAckFD: Int32 = 6
    /// S10-15: DEBUG-only window lifecycle acknowledgement; never part of the display wire.
    static let childWindowLifecycleFD: Int32 = 7
    /// S10-17 opt-in bootstrap side channel, distinct from control and frame transport.
    static let childIOSurfaceBootstrapFD: Int32 = 8

    static func configureSocket(_ fd: Int32) throws {
        var noSignal: Int32 = 1
        let status = setsockopt(
            fd,
            SOL_SOCKET,
            SO_NOSIGPIPE,
            &noSignal,
            socklen_t(MemoryLayout<Int32>.size)
        )
        if status != 0 { throw VMHostLaunchError.socketPair }
    }

    /// Creates the socketpair and configures both ends. `child` is left inheritable across exec.
    /// On failure nothing is left open.
    public static func makeSocketPair() throws -> (parent: Int32, child: Int32) {
        var sockets: [Int32] = [0, 0]
        guard socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0 else {
            throw VMHostLaunchError.socketPair
        }
        do {
            try configureSocket(sockets[0])
            try configureSocket(sockets[1])
        } catch {
            Darwin.close(sockets[0])
            Darwin.close(sockets[1])
            throw error
        }
        _ = fcntl(sockets[1], F_SETFD, 0) // keep the helper endpoint across exec
        return (sockets[0], sockets[1])
    }

    /// Both endpoints remain close-on-exec until `spawnHelper` explicitly maps the child end.
    public static func makeIOSurfaceBootstrapSocketPair() throws -> (parent: Int32, child: Int32) {
        bootstrapSpawnLock.lock()
        defer { bootstrapSpawnLock.unlock() }
        var sockets: [Int32] = [0, 0]
        guard socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0 else { throw VMHostLaunchError.socketPair }
        #if DEBUG
        bootstrapPairCreatedHook?(sockets[0], sockets[1])
        #endif
        do {
            guard fcntl(sockets[0], F_SETFD, FD_CLOEXEC) == 0,
                  fcntl(sockets[1], F_SETFD, FD_CLOEXEC) == 0 else { throw VMHostLaunchError.socketPair }
            try configureSocket(sockets[0])
            try configureSocket(sockets[1])
        } catch {
            Darwin.close(sockets[0])
            Darwin.close(sockets[1])
            throw VMHostLaunchError.socketPair
        }
        return (sockets[0], sockets[1])
    }

    /// `posix_spawn` of `path --socket-fd 3 <extraArguments>` with `childFD` on descriptor 3. With `input` (S10-16) the VMHost end of a
    /// second socketpair is also put on descriptor 4 and `--input-fd 4` is appended; with `display` (S11-06) the VMHost end of the
    /// frame-transport socketpair is put on descriptor 5 and `--display-fd 5` is appended. The mode flag (`--control-v2`) and
    /// `--bundle PATH` go through `extraArguments`. Without `input` and `display` the spawn is exactly as before. With
    /// `closeOtherDescriptors` (S11-06a, the control v2 client) every descriptor except 0-2 and the named ones is closed on exec.
    /// The optional S10-17 fd 8 requires that policy and close-on-exec on both original endpoints.
    public static func spawnHelper(
        path: String,
        extraArguments: [String] = [],
        parentFD: Int32,
        childFD: Int32,
        input: (parent: Int32, child: Int32)? = nil,
        inputVersion: UInt16 = 1,
        display: (parent: Int32, child: Int32)? = nil,
        benchmarkAck: (parent: Int32, child: Int32)? = nil,
        windowLifecycleTrigger: (parent: Int32, child: Int32)? = nil,
        iosurfaceBootstrap: (parent: Int32, child: Int32)? = nil,
        usbStorage: (parent: Int32, child: Int32)? = nil,
        closeOtherDescriptors: Bool = false
    ) throws -> pid_t {
        bootstrapSpawnLock.lock()
        defer { bootstrapSpawnLock.unlock() }
        guard iosurfaceBootstrap == nil || closeOtherDescriptors else { throw VMHostLaunchError.spawnFailed }
        if let pair = iosurfaceBootstrap {
            let descriptors = [parentFD, childFD, pair.parent, pair.child]
                + [input?.parent, input?.child, display?.parent, display?.child,
                   benchmarkAck?.parent, benchmarkAck?.child, windowLifecycleTrigger?.parent,
                   windowLifecycleTrigger?.child].compactMap { $0 }
            let parentFlags = fcntl(pair.parent, F_GETFD)
            let childFlags = fcntl(pair.child, F_GETFD)
            guard pair.parent >= 3, pair.child >= 3, Set(descriptors).count == descriptors.count,
                  parentFlags >= 0, childFlags >= 0,
                  parentFlags & FD_CLOEXEC != 0, childFlags & FD_CLOEXEC != 0 else { throw VMHostLaunchError.spawnFailed }
        }
        var actions: posix_spawn_file_actions_t?
        guard posix_spawn_file_actions_init(&actions) == 0 else { throw VMHostLaunchError.spawnFailed }
        defer { posix_spawn_file_actions_destroy(&actions) }
        var attributes: posix_spawnattr_t?
        guard posix_spawnattr_init(&attributes) == 0 else { throw VMHostLaunchError.spawnFailed }
        defer { posix_spawnattr_destroy(&attributes) }
        if closeOtherDescriptors {
            // Only the descriptors named below reach the child (3-8 and the standard ones): nothing else of the application leaks
            // into a VMHost (the parent end of another machine's socket would hide our EOF from that VMHost).
            guard posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT)) == 0 else { throw VMHostLaunchError.spawnFailed }
            for standard: Int32 in 0...2 {
                guard posix_spawn_file_actions_addinherit_np(&actions, standard) == 0 else { throw VMHostLaunchError.spawnFailed }
            }
        }

        let targetFD = childSocketFD
        var temporaries: [Int32] = []
        defer { temporaries.forEach { Darwin.close($0) } }
        var arguments = [path, "--socket-fd", String(targetFD)] + extraArguments
        if input != nil || display != nil || benchmarkAck != nil || windowLifecycleTrigger != nil || iosurfaceBootstrap != nil || usbStorage != nil {
            var mappings: [(source: Int32, target: Int32)] = [(childFD, targetFD)]
            if let input { mappings.append((input.child, childInputFD)) }
            if let display { mappings.append((display.child, childDisplayFD)) }
            if let benchmarkAck { mappings.append((benchmarkAck.child, childBenchmarkAckFD)) }
            if let windowLifecycleTrigger { mappings.append((windowLifecycleTrigger.child, childWindowLifecycleFD)) }
            if let iosurfaceBootstrap { mappings.append((iosurfaceBootstrap.child, childIOSurfaceBootstrapFD)) }
            if let usbStorage { mappings.append((usbStorage.child, 9)) }
            // The child ends could sit on 3-8 and be overwritten by the first dup2: move them above 9 first. The copies
            // are closed in the child after the dup2 and in this process after the spawn.
            var sources: [Int32] = []
            for mapping in mappings {
                let moved = fcntl(mapping.source, F_DUPFD_CLOEXEC, 10)
                guard moved >= 0 else { throw VMHostLaunchError.spawnFailed }
                temporaries.append(moved)
                sources.append(moved)
            }
            for (index, mapping) in mappings.enumerated() {
                guard posix_spawn_file_actions_adddup2(&actions, sources[index], mapping.target) == 0 else {
                    throw VMHostLaunchError.spawnFailed
                }
            }
            for moved in sources { _ = posix_spawn_file_actions_addclose(&actions, moved) }
            let targets = Set(mappings.map { $0.target })
            var originals = [childFD, parentFD]
            if let input { originals += [input.child, input.parent] }
            if let display { originals += [display.child, display.parent] }
            if let benchmarkAck { originals += [benchmarkAck.child, benchmarkAck.parent] }
            if let windowLifecycleTrigger { originals += [windowLifecycleTrigger.child, windowLifecycleTrigger.parent] }
            if let iosurfaceBootstrap { originals += [iosurfaceBootstrap.child, iosurfaceBootstrap.parent] }
            if let usbStorage { originals += [usbStorage.child, usbStorage.parent] }
            for descriptor in originals where !targets.contains(descriptor) {
                _ = posix_spawn_file_actions_addclose(&actions, descriptor)
            }
            if input != nil {
                guard inputVersion == 1 || inputVersion == 2 else { throw VMHostLaunchError.spawnFailed }
                arguments += ["--input-fd", String(childInputFD)]
                if inputVersion != 1 { arguments += ["--input-version", String(inputVersion)] }
            }
            if display != nil { arguments += ["--display-fd", String(childDisplayFD)] }
            if benchmarkAck != nil { arguments += ["--display-benchmark-ack-fd", String(childBenchmarkAckFD)] }
            if windowLifecycleTrigger != nil {
                arguments += ["--display-window-lifecycle-trigger-fd", String(childWindowLifecycleFD)]
            }
            if iosurfaceBootstrap != nil { arguments += ["--iosurface-bootstrap-fd", String(childIOSurfaceBootstrapFD)] }
            if usbStorage != nil { arguments += ["--usb-storage-fd", "9"] }
        } else {
            guard posix_spawn_file_actions_adddup2(&actions, childFD, targetFD) == 0 else {
                throw VMHostLaunchError.spawnFailed
            }
            if childFD != targetFD {
                _ = posix_spawn_file_actions_addclose(&actions, childFD)
            }
            if parentFD != targetFD {
                _ = posix_spawn_file_actions_addclose(&actions, parentFD)
            }
        }

        var argv: [UnsafeMutablePointer<CChar>?] = arguments.map { strdup($0) }
        argv.append(nil)
        defer { argv.forEach { if let value = $0 { free(value) } } }
        var pid: pid_t = 0
        let status = withUnsafePointer(to: actions) { actionPointer in
            withUnsafePointer(to: attributes) { attributePointer in
                path.withCString { executable in
                    argv.withUnsafeBufferPointer { pointers in
                        posix_spawn(&pid, executable, actionPointer, closeOtherDescriptors ? attributePointer : nil,
                                    pointers.baseAddress!, environ)
                    }
                }
            }
        }
        guard status == 0 else { throw VMHostLaunchError.spawnFailed }
        return pid
    }

    /// Waits for the child; returns its exit status, or 128 + signal when it was killed by a signal.
    public static func waitForChild(_ pid: pid_t) throws -> Int32 {
        var status: Int32 = 0
        while true {
            let waited = waitpid(pid, &status, 0)
            if waited == pid { break }
            if waited < 0 && errno == EINTR { continue }
            throw VMHostLaunchError.waitFailed
        }
        if status & 0x7F != 0 { return 128 + (status & 0x7F) }
        return (status >> 8) & 0xFF
    }

    public static func terminateChild(_ pid: pid_t) {
        _ = kill(pid, SIGTERM)
        for _ in 0..<50 {
            var childStatus: Int32 = 0
            let waited = waitpid(pid, &childStatus, WNOHANG)
            if waited == pid || (waited < 0 && errno == ECHILD) { return }
            if waited < 0 && errno != EINTR { break }
            usleep(10_000)
        }
        _ = kill(pid, SIGKILL)
        _ = try? waitForChild(pid)
    }
}
