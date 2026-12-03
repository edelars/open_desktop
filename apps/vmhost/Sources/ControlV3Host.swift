import Darwin
import Dispatch
import Foundation
import Security
import ODShared
#if canImport(ODHostABI)
import ODHostABI
#endif

/// Isolated product control route. All socket and state access belongs to the
/// calling thread; only a single ABI quantum runs on the worker queue.
final class ControlV3Host {
    private let fd: Int32
    private let stream: ControlV3Stream
    private var lock: BundleLock?
    private var lockFailure: BundleLockFailure?
    private var configured: ControlV2Configure?
    private var rtc: UInt64 = 0
    private var configureAttempted = false
    private var generation: UInt64 = 0
    private var state: UInt32 = 0
    private var high: UInt32 = 0
    private var replies: [(UInt32, ControlV3.Kind, ControlV3.Frame)] = []
    private var startInFlight: (id: UInt32, preparation: UInt64)?
    private struct Preparation {
        let config: UInt64
        let generation: UInt64
        let request: UInt32
        var cancelled = false
        var ready: UInt64 = 0
    }
    private let tools: PreparedToolsMediaOwner
    private let loadFirmware: () -> [UInt8]?
    private var preparation: Preparation?
    private var nextPreparation: UInt64 = 1
    private var selected: UInt32 = 1
    private var session: UInt64 = 0
    private var fenced = false
    private var stopping = false
    private var exitAfterDrain: Int32?
    private let quantumQueue = DispatchQueue(label: "org.opendesktop.product.quantum")
    private let quantumLock = NSLock()
    private var quantumPending = false
    private var quantumResult: (UInt32, UInt32)?
    private let quantumDone = DispatchSemaphore(value: 0)
    #if DEBUG
    private var testABIObserver: ((String, UInt32) -> Void)?
    private var testAfterDrain: ((() -> Void) -> Void)?
    private var testBeforePreparationWait: (() -> Void)?
    private var testAfterCreate: ((UInt32, UInt64, UInt64) -> Void)?
    private var testQuantumResult: ((UInt32, od_product_session_quantum_result_v1) -> Void)?
    #endif

    private init(fd: Int32, bundle: String) {
        self.fd = fd
        stream = ControlV3Stream(fd: fd)
        tools = PreparedToolsMediaOwner()
        loadFirmware = Self.firmware
        do { lock = try BundleLock.acquire(bundlePath: bundle) }
        catch let failure as BundleLockFailure { lockFailure = failure }
        catch { lockFailure = .io(0) }
    }

    #if DEBUG
    // In-process tests only; the command-line route always uses the production initializer.
    init(testFD: Int32, bundle: String, tools: PreparedToolsMediaOwner, firmware: @escaping () -> [UInt8]?,
         writeLimit: ((Int, Int) -> Int)? = nil, abiObserver: ((String, UInt32) -> Void)? = nil,
         afterDrain: ((() -> Void) -> Void)? = nil, beforePreparationWait: (() -> Void)? = nil,
         afterCreate: ((UInt32, UInt64, UInt64) -> Void)? = nil,
         quantumResult: ((UInt32, od_product_session_quantum_result_v1) -> Void)? = nil) {
        self.fd = testFD
        stream = ControlV3Stream(fd: testFD)
        stream.testWriteLimit = writeLimit
        testABIObserver = abiObserver
        testAfterDrain = afterDrain
        testBeforePreparationWait = beforePreparationWait
        testAfterCreate = afterCreate
        testQuantumResult = quantumResult
        self.tools = tools
        loadFirmware = firmware
        do { lock = try BundleLock.acquire(bundlePath: bundle) }
        catch let failure as BundleLockFailure { lockFailure = failure }
        catch { lockFailure = .io(0) }
    }
    #endif

    static func run(args: [String]) -> Int32 {
        guard args.count == 5, args.filter({ $0 == "--control-v3" }).count == 1 else { return 2 }
        var socket: String?, bundle: String?
        var i = 0
        while i < args.count {
            if args[i] == "--control-v3" { i += 1; continue }
            guard i + 1 < args.count else { return 2 }
            switch args[i] {
            case "--socket-fd": guard socket == nil else { return 2 }; socket = args[i + 1]
            case "--bundle": guard bundle == nil else { return 2 }; bundle = args[i + 1]
            default: return 2
            }
            i += 2
        }
        guard socket == "3", let bundle, bundle.hasPrefix("/"), bundle.utf8.count <= 1023,
              !bundle.utf8.contains(0) else { return 2 }
        var statbuf = stat()
        guard stat(bundle, &statbuf) == 0, statbuf.st_mode & S_IFMT == S_IFDIR, validSocket(3) else { return 2 }
        let host = ControlV3Host(fd: 3, bundle: bundle)
        defer { close(3) }
        return host.serve()
    }

    private static func validSocket(_ fd: Int32) -> Bool {
        var kind: Int32 = 0
        var len = socklen_t(MemoryLayout<Int32>.size)
        guard fcntl(fd, F_GETFL) >= 0,
              getsockopt(fd, SOL_SOCKET, SO_TYPE, &kind, &len) == 0, kind == SOCK_STREAM else { return false }
        var local = sockaddr_storage(), peer = sockaddr_storage()
        var localLen = socklen_t(MemoryLayout<sockaddr_storage>.size), peerLen = localLen
        let a = withUnsafeMutablePointer(to: &local) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(fd, $0, &localLen) } }
        let b = withUnsafeMutablePointer(to: &peer) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getpeername(fd, $0, &peerLen) } }
        return a == 0 && b == 0 && local.ss_family == AF_UNIX && peer.ss_family == AF_UNIX
    }

    func serve() -> Int32 {
        var handshake = false
        var result: Int32 = 6
        defer { _ = cleanup(); lock?.release() }
        while true {
            // Consume all currently available input before draining output or starting
            // a quantum. STOP/EOF received before the fence wins over START.
            if exitAfterDrain == nil {
                input: while true {
                    switch stream.receive() {
                    case .frame(let frame):
                        if handshake { do { try collectPreparation() } catch { return 6 } }
                        if exitAfterDrain != nil { break input }
                        if !handshake {
                            guard frame.kind == .hello else { return 4 }
                            do { try hello(frame) } catch { return 6 }
                            handshake = true
                        } else {
                            guard frame.kind != .hello else { return 4 }
                            do { try request(frame) } catch is ProtocolViolation { return 4 } catch { return 6 }
                        }
                        if exitAfterDrain != nil { break input }
                    case .wouldBlock: break input
                    case .eof: return 6
                    case .failure(let failure): return failure == .protocolViolation ? 4 : 6
                    }
                }
            }
            if exitAfterDrain == nil { do { try collectPreparation() } catch { return 6 } }
            if exitAfterDrain == nil, let (status, outcome) = takeQuantumResult() {
                if status != 0 || !(1...6).contains(outcome) {
                    state = 2
                    guard cleanup() else { return 6 }
                    do { try fatal(code: 30, outcome: 0, status: 6) } catch { return 6 }
                } else if outcome != 1 {
                    guard cleanup() else { return 6 }
                    state = outcome == 6 ? 2 : 0
                    do { try fatal(code: outcome == 6 ? 32 : 31, outcome: UInt64(outcome), status: outcome == 6 ? 5 : 0) } catch { return 6 }
                }
            }
            switch stream.drain() {
            case .failure: return 6
            case .drained:
                if let exitAfterDrain { result = exitAfterDrain; return result }
            case .wouldBlock: break
            }
            if fenced && !stopping && session != 0 { startQuantumIfIdle() }
            #if DEBUG
            testAfterDrain? { self.quantumQueue.sync {} }
            #endif
            var p = pollfd(fd: fd, events: Int16(POLLIN | (stream.hasPendingOutput ? POLLOUT : 0)), revents: 0)
            let n = poll(&p, 1, 10)
            if n < 0 && errno != EINTR { return 6 }
        }
    }

    private func hello(_ frame: ControlV3.Frame) throws {
        guard case let .hello(profile, required, optional, productVersion, mediaVersion) = try frame.message() else { return }
        if let failure = lockFailure {
            let code: UInt32
            switch failure { case .busy: code = 22; case .lockChanged: code = 23; case .invalid: code = 24; case .io: code = 20 }
            try handshakeFailure(code); return
        }
        if profile != 64 { try handshakeFailure(6); return }
        if required & 1 == 0 || required & ~UInt32(3) != 0 { try handshakeFailure(7); return }
        if productVersion != 0x10000 || ((required | optional) & 2 != 0 ? mediaVersion != 0x10000 : mediaVersion != 0) {
            try handshakeFailure(8); return
        }
        let caps = od_product_session_abi_capabilities_v1()
        guard od_product_session_abi_version() == 0x10000, caps & 1 != 0, caps <= UInt32.max else { try handshakeFailure(8); return }
        let availableTools = caps & 2 != 0 && od_tools_media_abi_version() == 0x10000
        if required & 2 != 0 && !availableTools { try handshakeFailure(8); return }
        selected = 1 | (((required | optional) & 2 != 0 && availableTools) ? 2 : 0)
        try stream.enqueue(ControlV3.Message.ready(profile: 64, selected: selected, productVersion: 0x10000,
            productCaps: UInt32(caps), mediaVersion: selected & 2 != 0 ? 0x10000 : 0, toolsAdmission: 0).frame(requestID: 0))
    }

    private func handshakeFailure(_ code: UInt32) throws {
        try stream.enqueue(ControlV3.Message.error(code: code, failedKind: 1, flags: 2, state: 0,
            aux0: 0, aux1: 0, detail: []).frame(requestID: 0))
        exitAfterDrain = 3
    }

    private func request(_ frame: ControlV3.Frame) throws {
        let id = frame.requestID
        if id <= high {
            if id == startInFlight?.id {
                guard frame.kind == .start else { try refusal(frame, 28, cache: false); return }
                try stream.enqueue(ControlV3.Message.ack(kind: frame.kind.rawValue, status: 1, state: state,
                    config: generation, preparation: startInFlight!.preparation).frame(requestID: id))
                return
            }
            guard let (_, kind, response) = replies.first(where: { $0.0 == id }) else { try refusal(frame, 29, cache: false); return }
            guard kind == frame.kind else { try refusal(frame, 28, cache: false); return }
            switch try response.message() {
            case let .ack(kind, _, state, config, preparation):
                try stream.enqueue(ControlV3.Message.ack(kind: kind, status: 2, state: state, config: config, preparation: preparation).frame(requestID: id))
            case let .error(code, failed, flags, state, aux0, aux1, detail):
                try stream.enqueue(ControlV3.Message.error(code: code, failedKind: failed, flags: flags | 1, state: state, aux0: aux0, aux1: aux1, detail: detail).frame(requestID: id))
            default: throw ControlV3.WireError.kind
            }
            return
        }
        guard high != UInt32.max && id == high + 1 else { throw ProtocolViolation() }
        high = id
        if startInFlight != nil && frame.kind != .stop { try refusal(frame, 27); return }
        switch try frame.message() {
        case let .configure(config, clock):
            if configureAttempted { try refusal(frame, 3); return }
            configureAttempted = true
            guard state == 0 else { try refusal(frame, 1); return }
            if let offset = frame.invalidConfigurationOffset { try refusal(frame, 4, aux0: UInt64(offset)); return }
            configured = config; rtc = clock; generation = 1
            try acknowledge(frame)
        case let .prepare(config, release):
            guard selected & 2 != 0 else { try refusal(frame, 7); return }
            guard configured != nil else { try refusal(frame, 2); return }
            guard config == generation else { try refusal(frame, 5); return }
            guard state == 0 else { try refusal(frame, 1); return }
            guard frame.validReleaseSelector else { try refusal(frame, 11); return }
            guard preparation == nil else { try refusal(frame, 12); return }
            guard nextPreparation != 0 else { try refusal(frame, 15); return }
            let number = nextPreparation
            nextPreparation = number == UInt64.max ? 0 : number + 1
            preparation = Preparation(config: config, generation: number, request: id)
            try tools.prepare(release: String(decoding: release, as: UTF8.self))
            try acknowledge(frame, preparation: number)
            try toolsStatus(preparation!, phase: 1)
        case let .cancel(config, number, request):
            guard configured != nil else { try refusal(frame, 2); return }
            guard config == generation else { try refusal(frame, 5); return }
            guard state == 0 else { try refusal(frame, 1); return }
            guard var current = preparation, current.config == config, current.generation == number,
                  current.request == request else { try refusal(frame, 14); return }
            if current.ready != 0 {
                PreparedToolsMediaOwner.release(current.ready); preparation = nil
                try acknowledge(frame, preparation: number)
            } else {
                let first = !current.cancelled
                current.cancelled = true; preparation = current
                try acknowledge(frame, preparation: number)
                if first { try toolsStatus(current, phase: 2) }
            }
        case let .start(operation, config, preparation):
            guard state == 0 else { try refusal(frame, 1); return }
            guard let configured else { try refusal(frame, 2); return }
            guard config == generation else { try refusal(frame, 5); return }
            if let current = self.preparation {
                guard current.ready != 0 else { try refusal(frame, 13); return }
                guard preparation == current.generation else { try refusal(frame, 14); return }
            } else if preparation != 0 { try refusal(frame, 14); return }
            // From here any launch refusal consumes the ready snapshot.
            var media = self.preparation?.ready ?? 0
            self.preparation = nil
            defer { if media != 0 { PreparedToolsMediaOwner.release(media) } }
            guard operation == 0 && configured.disks.isEmpty else { try refusal(frame, 9); return }
            let half = ProcessInfo.processInfo.physicalMemory / 2 / 1_048_576
            guard UInt64(configured.memoryMiB) <= half else { try refusal(frame, 10, aux0: UInt64(configured.memoryMiB), aux1: half); return }
            guard od_product_session_abi_version() == 0x10000, od_product_session_abi_capabilities_v1() & 1 != 0 else { try refusal(frame, 8); return }
            guard let firmware = loadFirmware() else { try refusal(frame, 21); return }
            var native = od_product_session_config_v1(struct_size: 40, flags: 0, profile: 1, vcpu_count: 1,
                ram_bytes: UInt64(configured.memoryMiB) * 1_048_576, rtc_base_unix_seconds: rtc, reserved0: 0)
            let originalMedia = media
            var handle: UInt64 = 0
            let status = firmware.withUnsafeBytes { bytes in
                od_product_session_create_v1(&native, bytes.bindMemory(to: UInt8.self).baseAddress, UInt64(bytes.count), &media, &handle)
            }
            #if DEBUG
            testAfterCreate?(status, media, handle)
            #endif
            if status != 0 {
                let code: UInt32
                switch status { case 2: code = 8; case 4: code = 22; case 5: code = 25; case 6: code = 21; case 7: code = 26; default: try fatal(code: 30, outcome: 0, status: 6); return }
                guard handle == 0 && media == originalMedia else {
                    media = 0
                    try fatal(code: 30, outcome: 0, status: 6); return
                }
                try refusal(frame, code); return
            }
            guard handle != 0 && media == 0 else {
                media = 0
                try fatal(code: 30, outcome: 0, status: 6); return
            }
            session = handle; state = 1
            let reply = try ControlV3.Message.ack(kind: frame.kind.rawValue, status: 0, state: state,
                config: generation, preparation: preparation).frame(requestID: frame.requestID)
            startInFlight = (frame.requestID, preparation)
            try stream.enqueue(reply, completion: { [weak self] in
                guard let self else { return }
                self.startInFlight = nil
                self.remember(frame, reply)
                if !self.stopping { self.fenced = true }
            })
        case let .stop(operation, config):
            guard config == generation else { try refusal(frame, 5); return }
            guard operation == 0 && (configured?.disks.isEmpty ?? true) else { try refusal(frame, 9); return }
            stopping = true; fenced = false
            guard cleanup() else { try fatal(code: 30, outcome: 0, status: 6); return }
            state = 0
            try acknowledge(frame)
            exitAfterDrain = 0
        default: throw ProtocolViolation()
        }
    }

    private func toolsStatus(_ current: Preparation, phase: UInt32, failure: UInt32 = 0) throws {
        try stream.enqueue(ControlV3.Message.toolsStatus(config: current.config, preparation: current.generation,
            request: current.request, phase: phase, failure: failure).frame(requestID: 0))
    }

    // nil denotes an ABI or host invariant failure, which remains fatal even after cancellation.
    static func preparationFailureCode(_ error: Error) -> UInt32? {
        switch error {
        case ToolsCatalog.Failure.trustUnavailable: return 16
        case ToolsCatalog.Failure.invalid, ToolsCatalog.Failure.pinMismatch,
             ToolsBundleVerifier.Failure.security, ToolsBundleVerifier.Failure.layout,
             ToolsBundleVerifier.Failure.invalidCatalog: return 17
        case ToolsBundleVerifier.Failure.releaseUnavailable,
             PreparedToolsMediaOwner.Failure.releaseUnavailable: return 18
        case ToolsCatalog.Failure.invalidImage, PreparedToolsMediaOwner.Failure.prepare(3...8): return 19
        case ToolsBundleVerifier.Failure.io, PreparedToolsMediaOwner.Failure.prepare(2): return 20
        case PreparedToolsMediaOwner.Failure.abiVersion: return 8
        case PreparedToolsMediaOwner.Failure.prepare(11): return 25
        default: return nil
        }
    }

    private func collectPreparation(wait: Bool = false) throws {
        guard let result = wait ? tools.wait() : tools.takeResult(), var current = preparation else { return }
        if case let .failure(error) = result, Self.preparationFailureCode(error) == nil {
            preparation = nil
            try fatal(code: 30, outcome: 0, status: 6)
            return
        }
        if current.cancelled {
            if case let .success(token) = result { PreparedToolsMediaOwner.release(token) }
            preparation = nil
            try toolsStatus(current, phase: 5)
            return
        }
        switch result {
        case let .success(token):
            current.ready = token; preparation = current
            try toolsStatus(current, phase: 3)
        case let .failure(error):
            preparation = nil
            // The fatal case was handled before cancellation.
            guard let code = Self.preparationFailureCode(error) else { preconditionFailure("unclassified preparation failure") }
            try toolsStatus(current, phase: 4, failure: code)
        }
    }

    private struct ProtocolViolation: Error {}

    private func acknowledge(_ frame: ControlV3.Frame, preparation: UInt64 = 0, completion: (() -> Void)? = nil) throws {
        let reply = try ControlV3.Message.ack(kind: frame.kind.rawValue, status: 0, state: state, config: generation, preparation: preparation).frame(requestID: frame.requestID)
        remember(frame, reply); try stream.enqueue(reply, completion: completion)
    }
    private func refusal(_ frame: ControlV3.Frame, _ code: UInt32, aux0: UInt64 = 0, aux1: UInt64 = 0, cache: Bool = true) throws {
        let reply = try ControlV3.Message.error(code: code, failedKind: frame.kind.rawValue, flags: 0, state: state, aux0: aux0, aux1: aux1, detail: []).frame(requestID: frame.requestID)
        if cache { remember(frame, reply) }; try stream.enqueue(reply)
    }
    private func remember(_ request: ControlV3.Frame, _ reply: ControlV3.Frame) {
        replies.append((request.requestID, request.kind, reply)); if replies.count > 64 { replies.removeFirst() }
    }
    private func fatal(code: UInt32, outcome: UInt64, status: Int32) throws {
        guard exitAfterDrain == nil else { return }
        stopping = true; fenced = false
        if code == 30 { state = 2 }
        try stream.enqueue(ControlV3.Message.error(code: code, failedKind: 0, flags: 2, state: state, aux0: outcome, aux1: 0, detail: []).frame(requestID: 0))
        exitAfterDrain = status
    }

    private func startQuantumIfIdle() {
        quantumLock.lock()
        guard !quantumPending else { quantumLock.unlock(); return }
        quantumPending = true
        quantumLock.unlock()
        let token = session
        quantumQueue.async { [self] in
            var result = od_product_session_quantum_result_v1(struct_size: 24, outcome: 0, instructions_retired: 0, virtual_ns: 0)
            let status = od_product_session_run_quantum_v1(token, 65536, &result)
            #if DEBUG
            testQuantumResult?(status, result)
            testABIObserver?("quantum", status)
            #endif
            quantumLock.lock()
            quantumResult = (status, result.outcome)
            quantumLock.unlock()
            quantumDone.signal()
        }
    }
    private func takeQuantumResult() -> (UInt32, UInt32)? {
        quantumLock.lock()
        let result = quantumResult
        quantumResult = nil
        if result != nil { quantumPending = false }
        quantumLock.unlock()
        if result != nil { quantumDone.wait() }
        return result
    }
    /// Stop is sticky and races the one outstanding ABI quantum. The session
    /// token remains owned until the quantum and destroy/join have completed.
    private func cleanup() -> Bool {
        if var current = preparation {
            if current.ready != 0 {
                PreparedToolsMediaOwner.release(current.ready); preparation = nil
            } else {
                current.cancelled = true; preparation = current
                #if DEBUG
                testBeforePreparationWait?()
                #endif
                do { try collectPreparation(wait: true) } catch { return false }
                if exitAfterDrain != nil { return false }
            }
        }
        guard session != 0 else { return true }
        fenced = false; stopping = true
        let stopStatus = od_product_session_request_stop_v1(session)
        #if DEBUG
        testABIObserver?("stop", stopStatus)
        #endif
        guard stopStatus == 0 else { return false }
        quantumLock.lock(); let pending = quantumPending; quantumLock.unlock()
        if pending {
            quantumDone.wait()
            quantumLock.lock(); quantumPending = false; quantumResult = nil; quantumLock.unlock()
        }
        let destroyStatus = od_product_session_destroy_v1(session)
        #if DEBUG
        testABIObserver?("destroy", destroyStatus)
        #endif
        guard destroyStatus == 0 else { return false }
        session = 0
        return true
    }

    /// Resolve the running helper via Security, then open each directory and
    /// the fixed resource without following symlinks. No caller path is used.
    private static func firmware() -> [UInt8]? {
        var current: SecCode?, code: SecStaticCode?, codeURL: CFURL?
        guard SecCodeCopySelf(SecCSFlags(), &current) == errSecSuccess, let current,
              SecCodeCopyStaticCode(current, SecCSFlags(), &code) == errSecSuccess, let code,
              SecCodeCopyPath(code, SecCSFlags(), &codeURL) == errSecSuccess, let codeURL else { return nil }
        let path = (codeURL as URL).path
        let suffix = "/Contents/Helpers/od-vmhost"
        guard path.hasSuffix(suffix) else { return nil }
        let app = String(path.dropLast(suffix.count))
        guard app.hasPrefix("/") else { return nil }
        var directory = open("/", O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        guard directory >= 0 else { return nil }
        defer { close(directory) }
        let components = app.split(separator: "/").map(String.init) + ["Contents", "Resources", "Firmware"]
        for component in components {
            guard component != ".", component != ".." else { return nil }
            let next = openat(directory, component, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
            guard next >= 0 else { return nil }
            close(directory); directory = next
        }
        let image = openat(directory, "firmware.bin", O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        guard image >= 0 else { return nil }
        defer { close(image) }
        var info = stat()
        guard fstat(image, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_size == 4_194_304 else { return nil }
        var bytes = [UInt8](repeating: 0, count: 4_194_304)
        var offset = 0
        while offset < bytes.count {
            let remaining = bytes.count - offset
            let n = bytes.withUnsafeMutableBytes { read(image, $0.baseAddress!.advanced(by: offset), remaining) }
            if n < 0 && errno == EINTR { continue }
            guard n > 0 else { return nil }
            offset += n
        }
        var extra: UInt8 = 0
        guard read(image, &extra, 1) == 0 else { return nil }
        return bytes
    }
}
