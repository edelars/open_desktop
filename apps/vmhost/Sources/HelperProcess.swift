import Darwin
import Foundation

// A child process of VMHost that speaks JSON lines on stdout (docs/specs/CLI.md section 9.3): `od-runner windows-install ...`.
//
// Ownership rules (the risk of slice 6 is the lifetime of the child):
//   - the child gets stdin `/dev/null`, stdout and stderr as pipes read by one thread, and ONLY the descriptors named in `inherit`
//     (`POSIX_SPAWN_CLOEXEC_DEFAULT`): the control socket, the other children's channels and the bundle files stay in VMHost;
//   - the child is always reaped (`waitpid`) by the reader thread, so `exit` is known without a signal handler;
//   - a drop of the control connection ends a `prepare` child through `terminate` (SIGTERM, grace, SIGKILL) from `teardown`; a running
//     machine gets SIGTERM only (a soft stop), and the hard limit is the watchdog's;
//   - a crash or SIGKILL of VMHost ends it through a watchdog: a `/bin/sh` that holds the reading end of a "lifeline" pipe whose
//     only writing end is in VMHost. When VMHost dies the pipe is closed, the watchdog sends SIGTERM to the child, waits up to 10 s
//     and sends SIGKILL. Normal ends kill the watchdog first (SIGKILL), so it never signals a PID that was reused; after the death of
//     VMHost the watchdog signals only a process whose start time is the one it wrote down (see `watchdogScript`).

final class HelperProcess {
    struct Exit: Equatable {
        /// Exit code; `-1` when the child was ended by a signal.
        var code: Int32
        /// The signal that ended the child, `0` after a normal exit.
        var signal: Int32
        var exitedNormally: Bool { signal == 0 }
    }

    struct Inherit {
        let source: Int32
        let target: Int32
    }

    enum SpawnError: Error, CustomStringConvertible {
        case failed(String, Int32)
        var description: String {
            switch self {
            case .failed(let what, let code): return "\(what) failed, errno \(code)"
            }
        }
        var errnoValue: Int32 { if case .failed(_, let code) = self { return code } else { return 0 } }
    }

    /// Lines of stdout that are not a JSON object, counted (their text is not kept: it may carry a path).
    private(set) var malformedLines = 0
    private let condition = NSCondition()
    private var events: [[String: Any]] = []
    private var exitValue: Exit?
    private var stderrTailBytes: [UInt8] = []
    private static let eventLimit = 8_192
    private static let stderrTailLimit = 2_048

    let pid: pid_t
    private var watchdogPID: pid_t = 0
    private var lifelineWriteFD: Int32 = -1

    private init(pid: pid_t) { self.pid = pid }

    // MARK: spawn

    private static func check(_ code: Int32, _ what: String) throws {
        guard code == 0 else { throw SpawnError.failed(what, code) }
    }

    /// `executable` must be an absolute path. `inherit` lists (descriptor of VMHost, number in the child); numbers below 3 are not allowed.
    static func spawn(executable: String, arguments: [String], inherit: [Inherit], watchdog: Bool = true,
                      environmentDefaults: [String: String] = [:]) throws -> HelperProcess {
        precondition(inherit.allSatisfy { $0.target >= 3 && $0.target < 64 }, "child descriptors are 3...63")
        var outPipe: [Int32] = [-1, -1]
        var errPipe: [Int32] = [-1, -1]
        guard pipe(&outPipe) == 0 else { throw SpawnError.failed("pipe", errno) }
        guard pipe(&errPipe) == 0 else {
            let code = errno
            outPipe.forEach { Darwin.close($0) }
            throw SpawnError.failed("pipe", code)
        }
        for fd in outPipe + errPipe { _ = fcntl(fd, F_SETFD, FD_CLOEXEC) }
        // Copies of the inherited descriptors above 63: a target number can never be the source of another dup2.
        var temporaries: [Int32] = []
        func cleanup() {
            temporaries.forEach { Darwin.close($0) }
            Darwin.close(outPipe[1])
            Darwin.close(errPipe[1])
        }
        var pairs: [(Int32, Int32)] = []
        for item in inherit {
            let copy = fcntl(item.source, F_DUPFD_CLOEXEC, 64)
            guard copy >= 0 else {
                let code = errno
                cleanup()
                Darwin.close(outPipe[0]); Darwin.close(errPipe[0])
                throw SpawnError.failed("fcntl(F_DUPFD_CLOEXEC)", code)
            }
            temporaries.append(copy)
            pairs.append((copy, item.target))
        }
        var actions: posix_spawn_file_actions_t?
        var attributes: posix_spawnattr_t?
        var pid: pid_t = 0
        var spawnResult: Int32 = posix_spawn_file_actions_init(&actions)
        if spawnResult == 0 {
            defer { posix_spawn_file_actions_destroy(&actions) }
            spawnResult = posix_spawnattr_init(&attributes)
            if spawnResult == 0 {
                defer { posix_spawnattr_destroy(&attributes) }
                spawnResult = fill(&actions, &attributes, outWrite: outPipe[1], errWrite: errPipe[1], pairs: pairs)
                if spawnResult == 0 {
                    let argv: [UnsafeMutablePointer<CChar>?] = ([executable] + arguments).map { strdup($0) } + [nil]
                    defer { argv.forEach { free($0) } }
                    spawnResult = spawnChild(pid: &pid, executable: executable, actions: &actions, attributes: &attributes,
                                             argv: argv, environmentDefaults: environmentDefaults)
                }
            }
        }
        cleanup()
        guard spawnResult == 0 else {
            Darwin.close(outPipe[0]); Darwin.close(errPipe[0])
            throw SpawnError.failed("posix_spawn", spawnResult)
        }
        let process = HelperProcess(pid: pid)
        if watchdog { process.startWatchdog() }
        let outRead = outPipe[0]
        let errRead = errPipe[0]
        let thread = Thread { process.readLoop(outRead: outRead, errRead: errRead) }
        thread.name = "od-vmhost-helper-reader"
        thread.start()
        return process
    }

    private static func spawnChild(pid: inout pid_t, executable: String, actions: inout posix_spawn_file_actions_t?,
                                   attributes: inout posix_spawnattr_t?, argv: [UnsafeMutablePointer<CChar>?],
                                   environmentDefaults: [String: String]) -> Int32 {
        let missing = environmentDefaults.filter { getenv($0.key) == nil }
        guard !missing.isEmpty else { return posix_spawn(&pid, executable, &actions, &attributes, argv, environ) }

        let added = missing.map { strdup("\($0.key)=\($0.value)") }
        defer { added.forEach { free($0) } }
        guard added.allSatisfy({ $0 != nil }) else { return ENOMEM }

        // Reuse the original C strings so the child inherits all entries byte for byte.
        var envp: [UnsafeMutablePointer<CChar>?] = added
        var inherited: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>? = environ
        while let entry = inherited, let value = entry.pointee {
            envp.append(value)
            inherited = entry.advanced(by: 1)
        }
        envp.append(nil)
        return posix_spawn(&pid, executable, &actions, &attributes, argv, envp)
    }

    private static func fill(_ actions: inout posix_spawn_file_actions_t?, _ attributes: inout posix_spawnattr_t?,
                             outWrite: Int32, errWrite: Int32, pairs: [(Int32, Int32)]) -> Int32 {
        var code = posix_spawn_file_actions_addopen(&actions, 0, "/dev/null", O_RDONLY, 0)
        if code != 0 { return code }
        code = posix_spawn_file_actions_adddup2(&actions, outWrite, 1)
        if code != 0 { return code }
        code = posix_spawn_file_actions_adddup2(&actions, errWrite, 2)
        if code != 0 { return code }
        for (source, target) in pairs {
            code = posix_spawn_file_actions_adddup2(&actions, source, target)
            if code != 0 { return code }
        }
        var defaults = sigset_t()
        var mask = sigset_t()
        sigfillset(&defaults)
        sigemptyset(&mask)
        code = posix_spawnattr_setsigdefault(&attributes, &defaults)
        if code != 0 { return code }
        code = posix_spawnattr_setsigmask(&attributes, &mask)
        if code != 0 { return code }
        return posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK))
    }

    // MARK: watchdog

    /// The script runs when its stdin (the lifeline) reaches EOF: VMHost is gone. It keeps no descriptor but stdin.
    ///
    /// The watchdog is a sibling of the child, not its parent (both were started by VMHost); when VMHost dies the child is adopted by launchd,
    /// and if it ends by itself its PID may be reused. So the script writes down the start time of the process at its own start (`ps -o lstart`,
    /// the child is certainly ours then: VMHost holds it) and signals the PID only while the start time is still the same. The residual limit:
    /// a PID that is reused within the same second as the start of the child, which a PID counter does not do. The one-second window before the
    /// script has read the start time is closed by the child itself (`--stop-on-parent-exit`).
    private static let watchdogScript = """
    p="$1"
    st=$(/bin/ps -o lstart= -p "$p" 2>/dev/null)
    ours() { [ -n "$st" ] && [ "$(/bin/ps -o lstart= -p "$p" 2>/dev/null)" = "$st" ]; }
    while read -r _l; do :; done
    ours && kill -TERM "$p" 2>/dev/null
    i=0
    while [ "$i" -lt 100 ] && ours; do sleep 0.1; i=$((i+1)); done
    ours && kill -KILL "$p" 2>/dev/null
    exit 0
    """

    private func startWatchdog() {
        var lifeline: [Int32] = [-1, -1]
        guard pipe(&lifeline) == 0 else { return }
        for fd in lifeline { _ = fcntl(fd, F_SETFD, FD_CLOEXEC) }
        var actions: posix_spawn_file_actions_t?
        var attributes: posix_spawnattr_t?
        guard posix_spawn_file_actions_init(&actions) == 0 else { lifeline.forEach { Darwin.close($0) }; return }
        defer { posix_spawn_file_actions_destroy(&actions) }
        guard posix_spawnattr_init(&attributes) == 0 else { lifeline.forEach { Darwin.close($0) }; return }
        defer { posix_spawnattr_destroy(&attributes) }
        _ = posix_spawn_file_actions_adddup2(&actions, lifeline[0], 0)
        _ = posix_spawn_file_actions_addopen(&actions, 1, "/dev/null", O_WRONLY, 0)
        _ = posix_spawn_file_actions_addopen(&actions, 2, "/dev/null", O_WRONLY, 0)
        var defaults = sigset_t()
        var mask = sigset_t()
        sigfillset(&defaults)
        sigemptyset(&mask)
        _ = posix_spawnattr_setsigdefault(&attributes, &defaults)
        _ = posix_spawnattr_setsigmask(&attributes, &mask)
        _ = posix_spawnattr_setflags(&attributes, Int16(POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK))
        let argv: [UnsafeMutablePointer<CChar>?] = ["/bin/sh", "-c", Self.watchdogScript, "od-watchdog", String(pid)].map { strdup($0) } + [nil]
        defer { argv.forEach { free($0) } }
        var watchdog: pid_t = 0
        let result = posix_spawn(&watchdog, "/bin/sh", &actions, &attributes, argv, environ)
        Darwin.close(lifeline[0])
        guard result == 0 else {
            Darwin.close(lifeline[1])
            fputs("od-vmhost: windows helper: watchdog was not started, errno \(result)\n", stderr)
            return
        }
        condition.lock()
        watchdogPID = watchdog
        lifelineWriteFD = lifeline[1]
        condition.unlock()
    }

    /// The child is over: the watchdog must not signal its PID any more. SIGKILL first, then the lifeline is closed.
    private func retireWatchdog() {
        condition.lock()
        let watchdog = watchdogPID
        let lifeline = lifelineWriteFD
        watchdogPID = 0
        lifelineWriteFD = -1
        condition.unlock()
        if watchdog > 0 {
            kill(watchdog, SIGKILL)
            var raw: Int32 = 0
            while waitpid(watchdog, &raw, 0) < 0 && errno == EINTR {}
        }
        if lifeline >= 0 { Darwin.close(lifeline) }
    }

    // MARK: reader

    private func readLoop(outRead: Int32, errRead: Int32) {
        var descriptors = [pollfd(fd: outRead, events: Int16(POLLIN), revents: 0), pollfd(fd: errRead, events: Int16(POLLIN), revents: 0)]
        var pending: [UInt8] = []
        var buffer = [UInt8](repeating: 0, count: 8_192)
        var open = [true, true]
        while open[0] || open[1] {
            for index in 0..<2 where !open[index] { descriptors[index].fd = -1 }
            let ready = poll(&descriptors, 2, -1)
            if ready < 0 { if errno == EINTR { continue }; break }
            for index in 0..<2 where open[index] && descriptors[index].revents != 0 {
                let count = buffer.withUnsafeMutableBytes { read(descriptors[index].fd, $0.baseAddress, $0.count) }
                if count < 0 && (errno == EINTR || errno == EAGAIN) { continue }
                if count <= 0 { open[index] = false; continue }
                if index == 0 {
                    pending.append(contentsOf: buffer[0..<count])
                    while let newline = pending.firstIndex(of: 0x0a) {
                        let line = Array(pending[0..<newline])
                        pending.removeSubrange(0...newline)
                        accept(line: line)
                    }
                    // A line without a newline that grows without bound is garbage: drop it.
                    if pending.count > 65_536 { pending.removeAll(); condition.lock(); malformedLines += 1; condition.unlock() }
                } else {
                    condition.lock()
                    stderrTailBytes.append(contentsOf: buffer[0..<count])
                    if stderrTailBytes.count > Self.stderrTailLimit { stderrTailBytes.removeFirst(stderrTailBytes.count - Self.stderrTailLimit) }
                    condition.unlock()
                }
            }
        }
        Darwin.close(outRead)
        Darwin.close(errRead)
        if !pending.isEmpty { accept(line: pending) }
        // Wait without reaping, so that the PID stays reserved while `terminate` may still signal it; reap under the lock.
        var info = siginfo_t()
        while waitid(P_PID, id_t(pid), &info, WEXITED | WNOWAIT) < 0 && errno == EINTR {}
        condition.lock()
        var raw: Int32 = 0
        var result: pid_t
        repeat { result = waitpid(pid, &raw, 0) } while result < 0 && errno == EINTR
        let signal = raw & 0x7f
        exitValue = result == pid ? Exit(code: signal == 0 ? (raw >> 8) & 0xff : -1, signal: signal) : Exit(code: -1, signal: 0)
        condition.broadcast()
        condition.unlock()
        retireWatchdog()
    }

    private func accept(line: [UInt8]) {
        guard !line.isEmpty else { return }
        let object = (try? JSONSerialization.jsonObject(with: Data(line))) as? [String: Any]
        condition.lock()
        defer { condition.unlock() }
        guard let object else { malformedLines += 1; return }
        events.append(object)
        if events.count > Self.eventLimit { events.removeFirst(events.count - Self.eventLimit) }
    }

    // MARK: use

    /// What the child printed since the last call, in order.
    func takeEvents() -> [[String: Any]] {
        condition.lock()
        defer { condition.unlock() }
        let taken = events
        events = []
        return taken
    }

    /// nil while the child lives.
    var exit: Exit? {
        condition.lock()
        defer { condition.unlock() }
        return exitValue
    }

    /// The end of stderr (2 KiB), for a detail line that is not shown to the user without checking.
    var stderrTail: String {
        condition.lock()
        defer { condition.unlock() }
        return String(decoding: stderrTailBytes, as: UTF8.self)
    }

    /// Waits for the exit and for the end of the pipes (all events are queued before `exit` is set). False on timeout.
    @discardableResult
    func waitForExit(timeout: TimeInterval) -> Bool {
        let deadline = Date(timeIntervalSinceNow: timeout)
        condition.lock()
        defer { condition.unlock() }
        while exitValue == nil {
            if !condition.wait(until: deadline) { return exitValue != nil }
        }
        return true
    }

    /// Sends `signal` while the child is not reaped (the PID is reserved by the zombie until `exit` is set).
    func send(signal: Int32) {
        condition.lock()
        defer { condition.unlock() }
        if exitValue == nil { kill(pid, signal) }
    }

    /// SIGTERM, wait up to `grace` seconds, SIGKILL, wait for the reaping. Blocks. Idempotent.
    @discardableResult
    func terminate(grace: TimeInterval) -> Exit {
        if exit == nil {
            send(signal: SIGTERM)
            if !waitForExit(timeout: grace) {
                send(signal: SIGKILL)
                waitForExit(timeout: 10)
            }
        }
        return exit ?? Exit(code: -1, signal: SIGKILL)
    }
}
