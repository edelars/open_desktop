import Darwin
import Dispatch
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODAtomics)
import ODAtomics
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// `--control-v2` mode of VMHost (S11-04): the I/O of control protocol v2 around `Lifecycle` (protocols/control/CONTROL_PROTOCOL_V2.md).
//
// One thread, one `poll(2)` loop over the control socket (fd 3), the optional frame socket (`--display-fd`, FRAME_TRANSPORT_V1.md)
// and the optional input channel (`--input-fd`). No read of the control socket blocks the polling of the profile session: the
// loop waits for readiness with a timeout equal to the next polling tick. The machine is a test-only profile without a guest:
// "running" means that the display session is stepped and its frames are published; the counter of polls in `STATS` is the
// observable sign of it.

struct ControlV2UsageError: Error, CustomStringConvertible {
    let message: String
    var description: String { message }
}

/// Command line of the v2 mode: `--control-v2 --socket-fd N --bundle PATH [--display-fd N] [--input-fd N]`, plus the TEST-ONLY
/// agent flags of S11-22: `--agent-test-inject FD` (the guest side of a detached agent channel is this stream socket) and
/// `--agent-test-shutdown-timeout-ms N` (shorter wait for `SHUTDOWN_DONE`; only together with `--agent-test-inject`).
/// S11-23 profile 32 is available only with `--stage11-agent-probe-test`; it owns COM2 in the real display session.
struct ControlV2Options {
    let socketFD: Int32
    let bundlePath: String
    let displayFD: Int32?
    let inputFD: Int32?
    let inputVersion: UInt16
    let agentTestFD: Int32?
    let agentTestShutdownTimeoutMs: UInt32?
    let firmwareOwnerTestImagePath: String?
    let firmwareOwnerConInTest: Bool
    let stage11AgentProbeTest: Bool
    let iosurfaceBootstrapFD: Int32?
    let usbStorageFD: Int32?
    /// `--windows-helper PATH`: the `od-runner` of profile 128. Without it the helper is `od-runner` next to this executable, and
    /// without that file the profile is not offered (`CONFIGURE` answers `unsupported`).
    let natMAC: String?
    let windowsHelperPath: String?
    /// `--windows-firmware PATH`: the firmware image for `run` (`--firmware` of the helper). Without it the bundle resource
    /// `Contents/Resources/Firmware/firmware.bin` next to `Contents/Helpers/`; without that file `START` answers `io_error`.
    let windowsFirmwarePath: String?
    /// TEST-ONLY `--windows-install-test-com1-completion` (ADR-0034, "Признаки завершения"): `--completion-source com1` for the child.
    let windowsInstallTestCOM1Completion: Bool
    /// TEST-ONLY `--windows-stop-grace-ms N`: the time between SIGTERM and SIGKILL of STOP (default 10 000 ms, INSTALL_MESSAGES.md 6).
    let windowsStopGraceMs: UInt32?

    static let usage = "usage: od-vmhost --control-v2 --socket-fd FD --bundle PATH [--display-fd FD] [--input-fd FD] "
        + "[--input-version 1|2] [--firmware-owner-test-image PATH [--firmware-owner-conin-test]] [--stage11-agent-probe-test] "
        + "[--agent-test-inject FD [--agent-test-shutdown-timeout-ms MS]] [--windows-helper PATH] [--windows-firmware PATH] "
        + "[--windows-install-test-com1-completion] [--windows-stop-grace-ms MS]"

    /// Returns nil when `--control-v2` is absent. Any other problem is a usage error (exit status 2, no frames).
    static func parse(_ args: [String]) throws -> ControlV2Options? {
        guard args.contains("--control-v2") else { return nil }
        var socketFD: Int32?
        var bundle: String?
        var displayFD: Int32?
        var inputFD: Int32?
        var inputVersion: UInt16 = 1
        var agentTestFD: Int32?
        var agentTestShutdownTimeoutMs: UInt32?
        var firmwareOwnerTestImagePath: String?
        var firmwareOwnerConInTest = false
        var stage11AgentProbeTest = false
        var iosurfaceBootstrapFD: Int32?
        var usbStorageFD: Int32?
        var natMAC: String?
        var windowsHelperPath: String?
        var windowsFirmwarePath: String?
        var windowsInstallTestCOM1Completion = false
        var windowsStopGraceMs: UInt32?
        var sawFlag = false
        var index = 0
        while index < args.count {
            let name = args[index]
            if name == "--control-v2" {
                guard !sawFlag else { throw ControlV2UsageError(message: usage) }
                sawFlag = true
                index += 1
                continue
            }
            if name == "--stage11-agent-probe-test" {
                guard !stage11AgentProbeTest else { throw ControlV2UsageError(message: usage) }
                stage11AgentProbeTest = true
                index += 1
                continue
            }
            if name == "--windows-install-test-com1-completion" {
                guard !windowsInstallTestCOM1Completion else { throw ControlV2UsageError(message: usage) }
                windowsInstallTestCOM1Completion = true
                index += 1
                continue
            }
            if name == "--firmware-owner-conin-test" {
                guard !firmwareOwnerConInTest else { throw ControlV2UsageError(message: usage) }
                firmwareOwnerConInTest = true
                index += 1
                continue
            }
            guard index + 1 < args.count else { throw ControlV2UsageError(message: usage) }
            let value = args[index + 1]
            switch name {
            case "--socket-fd": socketFD = try descriptor(value)
            case "--display-fd": displayFD = try descriptor(value)
            case "--input-fd": inputFD = try descriptor(value)
            case "--input-version":
                guard let version = UInt16(value), version == 1 || version == 2 else { throw ControlV2UsageError(message: usage) }
                inputVersion = version
            case "--bundle": bundle = value
            case "--agent-test-inject": agentTestFD = try descriptor(value)
            case "--agent-test-shutdown-timeout-ms":
                // AGENT_PROTOCOL_V1 5.4: host_timeout_ms is 1 000..3 600 000.
                guard let milliseconds = UInt32(value), (1_000...3_600_000).contains(milliseconds) else {
                    throw ControlV2UsageError(message: "--agent-test-shutdown-timeout-ms must be 1000..3600000")
                }
                agentTestShutdownTimeoutMs = milliseconds
            case "--firmware-owner-test-image":
                firmwareOwnerTestImagePath = value
            case "--iosurface-bootstrap-fd": iosurfaceBootstrapFD = try descriptor(value)
            case "--usb-storage-fd":
                guard usbStorageFD == nil else { throw ControlV2UsageError(message: usage) }
                usbStorageFD = try descriptor(value)
            case "--windows-stop-grace-ms":
                guard let milliseconds = UInt32(value), (10...60_000).contains(milliseconds) else {
                    throw ControlV2UsageError(message: "--windows-stop-grace-ms must be 10..60000")
                }
                windowsStopGraceMs = milliseconds
            case "--nat-mac":
                guard natMAC == nil, NATIdentity.valid(value) else {
                    throw ControlV2UsageError(message: "--nat-mac must be one valid lowercase local MAC")
                }
                natMAC = value
            case "--windows-helper":
                guard windowsHelperPath == nil, value.hasPrefix("/") else {
                    throw ControlV2UsageError(message: "--windows-helper must be given once, as an absolute path")
                }
                windowsHelperPath = value
            case "--windows-firmware":
                guard windowsFirmwarePath == nil, value.hasPrefix("/") else {
                    throw ControlV2UsageError(message: "--windows-firmware must be given once, as an absolute path")
                }
                windowsFirmwarePath = value
            default: throw ControlV2UsageError(message: usage)
            }
            index += 2
        }
        guard let socketFD, let bundle else { throw ControlV2UsageError(message: usage) }
        guard inputFD != nil || inputVersion == 1 else { throw ControlV2UsageError(message: usage) }
        guard agentTestShutdownTimeoutMs == nil || agentTestFD != nil else {
            throw ControlV2UsageError(message: "--agent-test-shutdown-timeout-ms needs --agent-test-inject")
        }
        guard !stage11AgentProbeTest || agentTestFD == nil else {
            throw ControlV2UsageError(message: "--stage11-agent-probe-test cannot be combined with --agent-test-inject")
        }
        if let imagePath = firmwareOwnerTestImagePath {
            guard displayFD != nil, inputFD != nil, inputVersion == 2 else {
                throw ControlV2UsageError(message: "--firmware-owner-test-image requires --display-fd, --input-fd and --input-version 2")
            }
            var info = stat()
            guard stat(imagePath, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG,
                  info.st_size > 0, info.st_size <= 4 * 1024 * 1024 else {
                throw ControlV2UsageError(message: "--firmware-owner-test-image must be a non-empty file no larger than 4 MiB")
            }
        } else if firmwareOwnerConInTest {
            throw ControlV2UsageError(message: "--firmware-owner-conin-test requires --firmware-owner-test-image")
        }
        guard !windowsInstallTestCOM1Completion || windowsHelperPath != nil || WindowsMachineRunner.siblingHelperPath().map(WindowsMachineRunner.isExecutableFile) == true else {
            throw ControlV2UsageError(message: "--windows-install-test-com1-completion needs the od-runner helper")
        }
        let descriptors = [socketFD] + [displayFD, inputFD, agentTestFD, iosurfaceBootstrapFD, usbStorageFD].compactMap { $0 }
        guard Set(descriptors).count == descriptors.count else {
            throw ControlV2UsageError(message: "descriptors of control, display, input and agent test must differ")
        }
        for descriptor in descriptors where fcntl(descriptor, F_GETFD) < 0 {
            throw ControlV2UsageError(message: "descriptor \(descriptor) is not open")
        }
        if let agentTestFD {
            try validateAgentTestSocket(agentTestFD)
            guard fcntl(agentTestFD, F_GETFL) >= 0 else {
                throw ControlV2UsageError(message: "--agent-test-inject descriptor flags are unavailable")
            }
        }
        if let usbStorageFD {
            var socketType: Int32 = 0
            var size = socklen_t(MemoryLayout<Int32>.size)
            guard getsockopt(usbStorageFD, SOL_SOCKET, SO_TYPE, &socketType, &size) == 0, socketType == SOCK_STREAM else {
                throw ControlV2UsageError(message: "--usb-storage-fd must be a stream socket")
            }
        }
        try validateBundlePath(bundle)
        try validateEndpoint(socketFD, role: "--socket-fd")
        if let displayFD { try validateEndpoint(displayFD, role: "--display-fd") }
        if let inputFD { try validateEndpoint(inputFD, role: "--input-fd") }
        if let iosurfaceBootstrapFD {
            guard iosurfaceBootstrapFD == 8 else { throw ControlV2UsageError(message: "bootstrap descriptor must be 8") }
            try validateEndpoint(iosurfaceBootstrapFD, role: "--iosurface-bootstrap-fd")
        }
        return ControlV2Options(socketFD: socketFD, bundlePath: bundle, displayFD: displayFD, inputFD: inputFD,
                                inputVersion: inputVersion, agentTestFD: agentTestFD,
                                agentTestShutdownTimeoutMs: agentTestShutdownTimeoutMs,
                                firmwareOwnerTestImagePath: firmwareOwnerTestImagePath,
                                firmwareOwnerConInTest: firmwareOwnerConInTest,
                                stage11AgentProbeTest: stage11AgentProbeTest, iosurfaceBootstrapFD: iosurfaceBootstrapFD, usbStorageFD: usbStorageFD,
                                natMAC: natMAC, windowsHelperPath: windowsHelperPath,
                                windowsFirmwarePath: windowsFirmwarePath,
                                windowsInstallTestCOM1Completion: windowsInstallTestCOM1Completion,
                                windowsStopGraceMs: windowsStopGraceMs)
    }

    /// The test-only injected guest endpoint is a stream socket. Validate it before ControlV2Host mutates descriptor flags.
    static func validateAgentTestSocket(_ fd: Int32) throws {
        var socketType: Int32 = 0
        var length = socklen_t(MemoryLayout<Int32>.size)
        guard getsockopt(fd, SOL_SOCKET, SO_TYPE, &socketType, &length) == 0,
              length == socklen_t(MemoryLayout<Int32>.size), socketType == SOCK_STREAM else {
            throw ControlV2UsageError(message: "--agent-test-inject requires an open stream socket")
        }
    }

    /// The control, display, and input transports are inherited connected AF_UNIX stream sockets.
    /// This preflight is deliberately read-only: all endpoint mutation happens after parse succeeds.
    private static func validateEndpoint(_ fd: Int32, role: String) throws {
        guard fcntl(fd, F_GETFD) >= 0, fcntl(fd, F_GETFL) >= 0 else {
            throw ControlV2UsageError(message: "\(role) requires an open connected AF_UNIX stream socket")
        }
        var socketType: Int32 = 0
        var typeLength = socklen_t(MemoryLayout<Int32>.size)
        guard getsockopt(fd, SOL_SOCKET, SO_TYPE, &socketType, &typeLength) == 0,
              typeLength == socklen_t(MemoryLayout<Int32>.size), socketType == SOCK_STREAM,
              let localFamily = socketFamily(fd, peer: false), localFamily == AF_UNIX,
              let peerFamily = socketFamily(fd, peer: true), peerFamily == AF_UNIX else {
            throw ControlV2UsageError(message: "\(role) requires an open connected AF_UNIX stream socket")
        }
    }

    private static func socketFamily(_ fd: Int32, peer: Bool) -> sa_family_t? {
        var address = sockaddr_storage()
        var length = socklen_t(MemoryLayout<sockaddr_storage>.size)
        let result = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                peer ? getpeername(fd, $0, &length) : getsockname(fd, $0, &length)
            }
        }
        guard result == 0 else { return nil }
        return address.ss_family
    }

    private static func descriptor(_ text: String) throws -> Int32 {
        guard let value = Int32(text), value >= 0 else { throw ControlV2UsageError(message: usage) }
        return value
    }

    /// VM_BUNDLE 7 item 1: absolute path, UTF-8 without NUL, at most 1023 bytes, an existing directory.
    private static func validateBundlePath(_ path: String) throws {
        let bytes = Array(path.utf8)
        guard path.hasPrefix("/"), bytes.count <= 1023, !bytes.contains(0) else {
            throw ControlV2UsageError(message: "--bundle must be an absolute path of at most 1023 bytes")
        }
        var info = stat()
        guard stat(path, &info) == 0, (info.st_mode & S_IFMT) == S_IFDIR else {
            throw ControlV2UsageError(message: "--bundle is not an existing directory")
        }
    }
}

// MARK: profile runner

struct DisplayProfileModeSnapshot {
    let modeChangeCount: UInt64
    let active: Bool
    let disabled: Bool
    let width: UInt32
    let height: UInt32
    let stride: UInt32
    let format: UInt32
}

/// Publish mode changes before frames on every profile poll, independently of DEBUG-only frame fault triggers.
func queueChangedProfileModes(_ modes: [DisplayProfileModeSnapshot], writers: [FrameTransportWriter]) throws {
    for (screen, writer) in writers.enumerated() where screen < modes.count {
        let mode = modes[screen]
        guard mode.modeChangeCount != writer.queuedMode else { continue }
        try writer.queueMode(count: mode.modeChangeCount, active: mode.active, disabled: mode.disabled,
                             width: mode.width, height: mode.height, stride: mode.stride, format: mode.format)
    }
}

/// A test-only display session (profiles 1/4/8/32) or an explicitly selected firmware-owner fixture (profile 16), published through
/// the frame transport writer (FrameTransport.swift as it is). Without `--display-fd` a session is stepped and counted, no frame is published.
final class DisplayProfileRunner: ProfileRunner, SessionAgentChannelProvider, Stage11AgentProbeSnapshotProvider {
    private enum Link { case none, awaitingHello, streaming, closed }
    /// The largest post-DONE advance of the fixed freestanding probe. This is
    /// a fixture bound, not a general guest shutdown timeout.
    private static let stage11AgentProbeHaltMaxQuanta = 128

    private let displayFD: Int32?
    private let firmwareOwnerTestImagePath: String?
    private let firmwareOwnerConInTest: Bool
    private let stage11AgentProbeTest: Bool
    private var link: Link
    private var helloBuffer: [UInt8] = []
    private var session: OpaquePointer?
    private var sessionProfile: UInt32?
    private var stage11AgentProbeHalted = false
    private var inputOwner: FirmwareInputOwner?
    private var writers: [FrameTransportWriter] = []
    private var lastOwnerFrameGeneration: UInt64 = 0
    /// Bounded, profile-16-only evidence for accepted keyboard records. Focus records are intentionally omitted.
    private var acceptedKeyboardUsageEvidence: [String] = []
    private var keyboardUsageEvidenceOverflow = 0
#if DEBUG
    /// Opt-in only for the inherited S10-15 product lifecycle socket and profile 4.
    private var windowLifecycleTriggerFD: Int32?
    private var windowLifecycleFault: DisplayFaultDriver?
#endif
    private(set) var isPolling = false
    private(set) var pollCount: UInt64 = 0
    private(set) var framesPublished: UInt64 = 0

    init(displayFD: Int32?, firmwareOwnerTestImagePath: String? = nil, firmwareOwnerConInTest: Bool = false,
         stage11AgentProbeTest: Bool = false) throws {
        self.displayFD = displayFD
        self.firmwareOwnerTestImagePath = firmwareOwnerTestImagePath
        self.firmwareOwnerConInTest = firmwareOwnerConInTest
        self.stage11AgentProbeTest = stage11AgentProbeTest
        link = displayFD == nil ? .none : .awaitingHello
        if let displayFD {
            // The frame socket is serviced without blocking, like the control socket.
            var one: Int32 = 1
            _ = setsockopt(displayFD, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
            let flags = fcntl(displayFD, F_GETFL)
            guard flags >= 0, fcntl(displayFD, F_SETFL, flags | O_NONBLOCK) == 0,
                  fcntl(displayFD, F_SETFD, FD_CLOEXEC) == 0 else {
                throw FrameTransportError.channel("display socket flags errno \(errno)")
            }
        }
    }

    // MARK: ProfileRunner

    func start(profile: UInt32, screens: Int) throws {
        if profile == ControlV2Configure.stage10FirmwareOwnerTestProfile {
            guard screens == 1, let imagePath = firmwareOwnerTestImagePath else {
                throw FrameTransportError.hostRefusal("firmware-owner test profile requires one screen and --firmware-owner-test-image")
            }
            let owner = FirmwareInputOwner()
            do {
                try owner.start(imagePath: imagePath, withXHCI: true, primeQueueFull: false,
                                conInProbe: firmwareOwnerConInTest)
                guard let mode = owner.currentModeSnapshot() else {
                    throw FrameTransportError.hostRefusal("firmware-owner test profile has no active display mode")
                }
                let ownerWriters: [FrameTransportWriter]
                if displayFD != nil {
                    ownerWriters = [try FrameTransportWriter(maxWidth: mode.width, maxHeight: mode.height)]
                } else {
                    ownerWriters = []
                }
                writers = ownerWriters
                inputOwner = owner
            } catch {
                owner.close()
                throw error
            }
            lastOwnerFrameGeneration = 0
            pollCount = 0
            framesPublished = 0
            isPolling = true
            return
        }
        let expectedScreens = profile == OD_DISPLAY_PROFILE_TWO_SCREENS_TEST.rawValue ? 2 : 1
        guard (profile == OD_DISPLAY_PROFILE_TEST_PATTERN.rawValue ||
               profile == OD_DISPLAY_PROFILE_TWO_SCREENS_TEST.rawValue ||
               profile == OD_DISPLAY_PROFILE_STAGE11_AGENT_SESSION_TEST.rawValue ||
               profile == OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue),
              (profile != OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue || stage11AgentProbeTest),
              screens == expectedScreens else {
            throw FrameTransportError.hostRefusal("unsupported test-only display profile/screens")
        }
        var config = od_display_session_config()
        config.abi_version = vmhost_display_abi_version_v1()
        config.struct_size = UInt32(OD_DISPLAY_SESSION_CONFIG_SIZE_V1)
        config.profile = profile
        var created: OpaquePointer?
        let status = od_display_session_create(&config, &created)
        guard status == OD_DISPLAY_STATUS_OK.rawValue, let created else {
            throw FrameTransportError.displayABI("od_display_session_create", status)
        }
        var built: [FrameTransportWriter] = []
        if displayFD != nil {
            do {
                // Section 11.3 of the frame transport: one object per screen, all created before the first ANNOUNCE.
                // The profile-8 guest has no mode until it runs; writerLimits uses the device bounds and MODE reports
                // inactive, so the viewer remains in its normal no-signal state until the guest programs a mode.
                built = try DisplaySmoke.makeWriters(session: created, screens: screens, queue: NotificationQueue())
            } catch {
                _ = od_display_session_destroy(created)
                throw error
            }
        }
        session = created
        sessionProfile = profile
        stage11AgentProbeHalted = false
        writers = built
#if DEBUG
        if displayFD != nil, profile == OD_DISPLAY_PROFILE_TWO_SCREENS_TEST.rawValue,
           let triggerPath = ProcessInfo.processInfo.environment["OD_TEST_WINDOW_LIFECYCLE_SOCKET"] {
            let triggerFD = try Self.connectWindowLifecycleSocket(path: triggerPath)
            windowLifecycleTriggerFD = triggerFD
            windowLifecycleFault = DisplayFaultDriver(fault: .windowLifecycle, windowLifecycleTriggerFD: triggerFD)
        }
#endif
        pollCount = 0
        framesPublished = 0
        isPolling = true
    }

    func pause() { isPolling = false }

    func makeSessionAgentChannel() throws -> AgentByteChannel {
        guard let session else {
            throw AgentChannelABIError(function: "session-owned COM2 profile is unavailable", status: UInt32(OD_AGENT_STATUS_INVALID_HANDLE.rawValue))
        }
        return try SessionAgentChannel.acquire(session: session)
    }

    func stage11AgentProbeSnapshot() throws -> Stage11AgentProbeSnapshot {
        guard stage11AgentProbeTest,
              sessionProfile == OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue,
              let session else {
            throw FrameTransportError.hostRefusal("S11-23 probe RAM snapshot is unavailable outside profile 32")
        }
        try advanceStage11AgentProbeUntilHalted(session: session)
        var raw = od_stage11_agent_probe_snapshot()
        let status = od_display_session_stage11_agent_probe_snapshot_for_test(session, &raw)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_stage11_agent_probe_snapshot_for_test", status)
        }
        return Stage11AgentProbeSnapshot(raw, engineHalted: stage11AgentProbeHalted)
    }

    func resume(reason: ControlV2Reason) {
        // The guest clock is corrected by the agent link (TIME_SYNC reason 2, S11-22); these profiles have no guest clock.
        isPolling = true
    }

    func stop() throws {
        isPolling = false
        writers = []
        closeLink()
        if let inputOwner {
            if firmwareOwnerConInTest, !inputOwner.conInComplete {
                throw FrameTransportError.hostRefusal("firmware-owner ConIn fixture stopped before verified UP")
            }
            let usages = acceptedKeyboardUsageEvidence.joined(separator: ",")
            fputs("od-vmhost: control-v2: firmware-owner test stopped acceptedInput=\(inputOwner.accepted) keyboardUsages=\(usages) keyboardUsageOverflow=\(keyboardUsageEvidenceOverflow)\n", stderr)
            try inputOwner.closeChecked()
        }
        inputOwner = nil
        lastOwnerFrameGeneration = 0
#if DEBUG
        closeWindowLifecycleSocket()
#endif
        guard let session else { return }
        self.session = nil
        sessionProfile = nil
        stage11AgentProbeHalted = false
        let status = od_display_session_destroy(session)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else { throw FrameTransportError.displayABI("od_display_session_destroy", status) }
    }

    /// Teardown after an error or EOF: destroys the session without reporting.
    func teardown() {
        isPolling = false
        writers = []
        closeLink()
        inputOwner?.close()
        inputOwner = nil
        lastOwnerFrameGeneration = 0
#if DEBUG
        closeWindowLifecycleSocket()
#endif
        if let session {
            self.session = nil
            sessionProfile = nil
            stage11AgentProbeHalted = false
            _ = od_display_session_destroy(session)
        }
    }

    // MARK: polling

    /// One quantum of the profile and, when a reader is connected, the publication of what changed (the body of the loop of
    /// `--display-smoke`). A throw is a failure of the host ABI; a failure of the frame socket only closes the frame link.
    func pollOnce() throws {
        guard isPolling else { return }
        if let inputOwner {
            guard inputOwner.serviceSafePoint() else {
                throw FrameTransportError.hostRefusal("firmware-owner safe-point run failed")
            }
            try inputOwner.refreshMode()
            guard link == .streaming, let displayFD, let writer = writers.first,
                  let mode = inputOwner.currentModeSnapshot(), mode.modeChangeCount > 0 else { return }
            let frameInfo = try inputOwner.displayInfoForHost()
            guard frameInfo.frame_generation > 0 else { return }
            if firmwareOwnerConInTest, inputOwner.pendingConInDown != nil {
                try inputOwner.publishPendingConInStage { stageMode in
                    let published = try writer.publishFrame(mode: stageMode) { destination, length, info in
                        inputOwner.readFrameInto(destination, length, &info)
                    }
                    try writer.flush(fd: displayFD)
                    guard published else { return nil }
                    self.lastOwnerFrameGeneration = stageMode.generation
                    self.framesPublished += 1
                    return stageMode.generation
                }
            }
            if frameInfo.frame_generation != lastOwnerFrameGeneration {
                var odMode = od_display_mode()
                odMode.abi_version = vmhost_display_abi_version_v1()
                odMode.struct_size = UInt32(OD_DISPLAY_MODE_SIZE_V1)
                odMode.width = frameInfo.width
                odMode.height = frameInfo.height
                odMode.stride = frameInfo.stride
                odMode.format = frameInfo.format
                odMode.flags = vmhost_display_mode_flag_active()
                odMode.generation = frameInfo.frame_generation
                odMode.mode_change_count = frameInfo.mode_epoch
                let published = try writer.publishFrame(mode: odMode) { destination, length, info in
                    inputOwner.readFrameInto(destination, length, &info)
                }
                if published { lastOwnerFrameGeneration = frameInfo.frame_generation; framesPublished += 1 }
            }
            try writer.flush(fd: displayFD)
            pollCount += 1
            return
        }
        guard let session else { return }
        // The profile-32 firmware intentionally spins while waiting for COM2 bytes. Keep its PIO quantum small so the control
        // socket is serviced between polls; the long default quantum can monopolize the event loop in that guest wait loop.
        let instructionBudget: UInt64 = sessionProfile == OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue ? 64 : 1_000_000
        _ = try stepDisplaySession(session, instructionBudget: instructionBudget)
        pollCount += 1
        guard link == .streaming, let displayFD else { return }
        do {
            let modeSnapshots = try writers.indices.map { screen in
                let mode = try DisplaySmoke.screenMode(session, screen: screen)
                return DisplayProfileModeSnapshot(
                    modeChangeCount: mode.mode_change_count,
                    active: mode.flags & 1 != 0,
                    disabled: mode.flags & 4 != 0,
                    width: mode.width,
                    height: mode.height,
                    stride: mode.stride,
                    format: mode.format)
            }
            try queueChangedProfileModes(modeSnapshots, writers: writers)

            let publishFromDevice = {
                for (screen, current) in self.writers.enumerated() {
                    let mode = try DisplaySmoke.screenMode(session, screen: screen)
                    guard mode.flags & 1 != 0, mode.flags & 2 != 0,
                          mode.generation > current.lastPublishedGeneration else { continue }
                    let plain = od_display_mode(abi_version: vmhost_display_abi_version_v1(),
                                                struct_size: UInt32(OD_DISPLAY_MODE_SIZE_V1), width: mode.width,
                                                height: mode.height, stride: mode.stride, format: mode.format,
                                                flags: mode.flags, reserved: 0, generation: mode.generation,
                                                mode_change_count: mode.mode_change_count)
                    if try current.publishFrame(session: session, mode: plain) { self.framesPublished += 1 }
                }
            }
#if DEBUG
            if let windowLifecycleFault, let writer = writers.first {
                try windowLifecycleFault.tick(writer: writer, session: session, fd: displayFD, publishFromDevice: publishFromDevice)
            } else {
                try publishFromDevice()
            }
#else
            try publishFromDevice()
#endif
            if let cursor = try DisplaySmoke.cursorSnapshot(session) {
                _ = try writers[0].publishCursor(cursor, readImage: { destination, length in
                    try DisplaySmoke.readCursorImage(session, into: destination, length: length)
                })
            }
            try writers[0].flush(fd: displayFD)
        } catch let error as FrameTransportError {
            switch error {
            case .displayABI: throw error
            default:
                fputs("od-vmhost: control-v2: frame link closed: \(error)\n", stderr)
                closeLink()
            }
        }
    }

    private func stepDisplaySession(_ session: OpaquePointer, instructionBudget: UInt64) throws -> od_display_step_report {
        var report = od_display_step_report()
        report.abi_version = vmhost_display_abi_version_v1()
        report.struct_size = UInt32(OD_DISPLAY_STEP_REPORT_SIZE_V1)
        let status = od_display_session_step(session, instructionBudget, &report)
        guard status == OD_DISPLAY_STATUS_OK.rawValue else {
            throw FrameTransportError.displayABI("od_display_session_step", status)
        }
        if sessionProfile == OD_DISPLAY_PROFILE_STAGE11_AGENT_PROBE_TEST.rawValue {
            switch report.outcome {
            case UInt32(OD_DISPLAY_STEP_HALTED.rawValue):
                stage11AgentProbeHalted = true
            case UInt32(OD_DISPLAY_STEP_BUDGET_EXHAUSTED.rawValue):
                break
            default:
                throw FrameTransportError.hostRefusal("S11-23 probe engine returned non-terminal outcome \(report.outcome)")
            }
        }
        return report
    }

    private func advanceStage11AgentProbeUntilHalted(session: OpaquePointer) throws {
        guard !stage11AgentProbeHalted else { return }
        for _ in 0..<Self.stage11AgentProbeHaltMaxQuanta {
            _ = try stepDisplaySession(session, instructionBudget: 64)
            if stage11AgentProbeHalted { return }
        }
        throw FrameTransportError.hostRefusal("S11-23 probe did not reach HLT within \(Self.stage11AgentProbeHaltMaxQuanta) post-DONE quanta")
    }

#if DEBUG
    private static func connectWindowLifecycleSocket(path: String) throws -> Int32 {
        let encodedPath = path.utf8CString
        var address = sockaddr_un()
        guard path.hasPrefix("/"), !path.utf8.contains(0), encodedPath.count < MemoryLayout.size(ofValue: address.sun_path) else {
            throw FrameTransportError.hostRefusal("invalid OD_TEST_WINDOW_LIFECYCLE_SOCKET path")
        }
        let fd = socket(AF_UNIX, SOCK_STREAM, 0)
        guard fd >= 0 else { throw FrameTransportError.channel("window-lifecycle socket errno \(errno)") }
        address.sun_family = sa_family_t(AF_UNIX)
        address.sun_len = UInt8(MemoryLayout<sockaddr_un>.size)
        withUnsafeMutableBytes(of: &address.sun_path) { bytes in
            bytes.copyBytes(from: encodedPath.map { UInt8(bitPattern: $0) })
        }
        let connected = withUnsafePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                Darwin.connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
            }
        }
        guard connected == 0 else {
            let code = errno
            Darwin.close(fd)
            throw FrameTransportError.channel("window-lifecycle socket connect errno \(code)")
        }
        var noSigpipe: Int32 = 1
        let flags = fcntl(fd, F_GETFL)
        guard setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noSigpipe, socklen_t(MemoryLayout<Int32>.size)) == 0,
              flags >= 0, fcntl(fd, F_SETFL, flags | O_NONBLOCK) == 0,
              fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else {
            let code = errno
            Darwin.close(fd)
            throw FrameTransportError.channel("window-lifecycle socket flags errno \(code)")
        }
        return fd
    }

    private func closeWindowLifecycleSocket() {
        if let fd = windowLifecycleTriggerFD { Darwin.close(fd) }
        windowLifecycleTriggerFD = nil
        windowLifecycleFault = nil
    }
#endif

    // MARK: frame link

    /// `poll` events for the frame socket. Before START nothing is read: a `HELLO` that arrives early waits in the socket.
    var displayPollEvents: Int16 {
        guard let _ = displayFD, session != nil || inputOwner != nil else { return 0 }
        switch link {
        case .none, .closed: return 0
        case .awaitingHello: return Int16(POLLIN)
        case .streaming:
            return Int16(POLLIN) | (writers.first?.hasPendingOutput == true ? Int16(POLLOUT) : 0)
        }
    }

    var displayDescriptor: Int32? { link == .none || link == .closed ? nil : displayFD }

    func serviceDisplay(revents: Int16) {
        guard let displayFD, revents != 0 else { return }
        switch link {
        case .none, .closed: return
        case .awaitingHello:
            readHello(fd: displayFD)
        case .streaming:
            if revents & Int16(POLLIN) != 0 {
                var byte: UInt8 = 0
                let count = Darwin.recv(displayFD, &byte, 1, Int32(MSG_DONTWAIT))
                if count > 0 {
                    fputs("od-vmhost: control-v2: frame link closed: bytes from the reader after HELLO\n", stderr)
                    closeLink()
                    return
                }
                if count == 0 { return closeLink() }
                if errno != EAGAIN, errno != EWOULDBLOCK, errno != EINTR { return closeLink() }
            } else if revents & Int16(POLLERR | POLLNVAL | POLLHUP) != 0 {
                return closeLink()
            }
            if revents & Int16(POLLOUT) != 0 {
                do { try writers.first?.flush(fd: displayFD) } catch { closeLink() }
            }
        }
    }

    /// FRAME_TRANSPORT_V1.md 6.1 without blocking: 16 bytes of HELLO, then ANNOUNCE of every screen and the first MODE of each.
    private func readHello(fd: Int32) {
        var buffer = [UInt8](repeating: 0, count: 16 - helloBuffer.count)
        let count = buffer.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
        if count == 0 { return closeLink() }
        if count < 0 {
            if errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR { return }
            return closeLink()
        }
        helloBuffer.append(contentsOf: buffer[..<count])
        guard helloBuffer.count == 16 else { return }
        let hello = helloBuffer
        helloBuffer = []
        guard Array(hello[0..<4]) == Array("ODFT".utf8) else { return closeLink() }
        // Mirrors `Message.version` of FrameTransport.swift (3): a HELLO of another version gets a VERSION reply.
        if hello.readLE(UInt16.self, at: 4) != 3 {
            var reply = Array("ODFT".utf8)
            reply += [3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
            _ = reply.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
            return closeLink()
        }
        guard hello.readLE(UInt16.self, at: 6) == 1, hello.readLE(UInt32.self, at: 8) == 0,
              hello.readLE(UInt32.self, at: 12) == 0 else { return closeLink() }
        do {
            for announced in writers { try announced.sendAnnounce(on: fd, screenCount: writers.count) }
            if let session {
                for (screen, writer) in writers.enumerated() {
                    let mode = try DisplaySmoke.screenMode(session, screen: screen)
                    try writer.queueMode(count: mode.mode_change_count, active: mode.flags & 1 != 0,
                                         disabled: mode.flags & 4 != 0, width: mode.width, height: mode.height,
                                         stride: mode.stride, format: mode.format)
                }
            } else if let inputOwner, let mode = inputOwner.currentModeSnapshot() {
                try writers.first?.queueMode(count: mode.modeChangeCount, active: true, width: mode.width,
                                             height: mode.height, stride: mode.width * 4, format: 1)
            } else {
                return closeLink()
            }
            link = .streaming
            try writers.first?.flush(fd: fd)
        } catch {
            fputs("od-vmhost: control-v2: frame link closed: \(error)\n", stderr)
            closeLink()
        }
    }

    private func closeLink() {
        if let displayFD, link != .closed, link != .none {
            Darwin.close(displayFD)
        }
        if link != .none { link = .closed }
    }

    /// The mode of screen 0 for the input channel (INPUT_TRANSPORT_V1.md section 8); nil without a session or a signal.
    func currentInputMode() -> InputDisplayMode? {
        if let inputOwner { return inputOwner.currentModeSnapshot() }
        guard let session, let mode = try? DisplaySmoke.screenMode(session, screen: 0), mode.flags & 1 != 0 else { return nil }
        return InputDisplayMode(modeChangeCount: mode.mode_change_count, width: mode.width, height: mode.height)
    }

    var hasInputOwner: Bool { inputOwner != nil }
    var pauseOwnerInputDrain: Bool { firmwareOwnerConInTest && inputOwner?.pendingConInDown != nil }

    func submitOwnerInput(_ record: InputRecord, mode: InputDisplayMode?) -> InputHostChannel.OwnerDisposition {
        guard let inputOwner else { return .discard }
        let result = inputOwner.submit(record, currentMode: mode)
        if case .accepted = result, case .usage(let usage) = record, usage.page == InputUsagePage.keyboard {
            if acceptedKeyboardUsageEvidence.count < 32 {
                acceptedKeyboardUsageEvidence.append(String(format: "%04x/%04x:%@", usage.page, usage.id, usage.down ? "DOWN" : "UP"))
            } else {
                keyboardUsageEvidenceOverflow += 1
            }
        }
        return result
    }

    func serviceOwnerSafePoint() -> Bool { inputOwner?.serviceSafePoint() ?? false }
}

// MARK: connection

private func monotonicNs() -> UInt64 { DispatchTime.now().uptimeNanoseconds }

/// `hw.memsize`.
private func physicalMemoryBytes() -> UInt64 {
    var value: UInt64 = 0
    var size = MemoryLayout<UInt64>.size
    guard sysctlbyname("hw.memsize", &value, &size, nil, 0) == 0 else { return 0 }
    return value
}

/// Resident set size of this process (`mach_task_basic_info.resident_size`, the current value, not the peak).
func residentSetSizeBytes() -> UInt64 {
    var info = mach_task_basic_info()
    var count = mach_msg_type_number_t(MemoryLayout<mach_task_basic_info>.size / MemoryLayout<natural_t>.size)
    let result = withUnsafeMutablePointer(to: &info) { pointer in
        pointer.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(MACH_TASK_BASIC_INFO), $0, &count)
        }
    }
    return result == KERN_SUCCESS ? UInt64(info.resident_size) : 0
}

enum ControlV2Host {
    /// Runs the mode to its end and returns the exit status of the process (section 12.3).
    static func run(_ options: ControlV2Options) -> Int32 {
        signal(SIGPIPE, SIG_IGN)
        var authenticatedConnection: (direct: NSXPCConnection, broker: NSXPCConnection)?
        let directMonitor = IOSurfaceDirectMonitor(controlFD: options.socketFD)
        if let fd = options.iosurfaceBootstrapFD {
            var receivedRecord = IOSurfaceRelayRecord.receive(from: fd)
            close(fd)
            guard var record = receivedRecord else { return VMHostExitStatus.usage }
            receivedRecord?.clearCapability()
            receivedRecord = nil
            let connection = IOSurfaceBrokerClient.connect(record: record, monitor: directMonitor)
            record.clearCapability()
            guard let connection, directMonitor.isAlive() else { return VMHostExitStatus.usage }
            authenticatedConnection = connection
        }
        defer {
            directMonitor.disarm()
            authenticatedConnection?.direct.invalidate()
            authenticatedConnection?.broker.invalidate()
        }
        let socketFD = options.socketFD
        var one: Int32 = 1
        _ = setsockopt(socketFD, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        let flags = fcntl(socketFD, F_GETFL)
        guard flags >= 0, fcntl(socketFD, F_SETFL, flags | O_NONBLOCK) == 0, fcntl(socketFD, F_SETFD, FD_CLOEXEC) == 0 else {
            fputs("od-vmhost: control-v2: control socket flags errno \(errno)\n", stderr)
            return VMHostExitStatus.usage
        }
        let displayRunner: DisplayProfileRunner
        let input: InputHostChannel?
        let agentFactory: ((Int32) throws -> TestAgentChannel)?
        if options.agentTestFD != nil {
            agentFactory = { fd in try TestAgentChannel(fd: fd) }
        } else {
            agentFactory = nil
        }
        do {
            displayRunner = try DisplayProfileRunner(displayFD: options.displayFD,
                                              firmwareOwnerTestImagePath: options.firmwareOwnerTestImagePath,
                                              firmwareOwnerConInTest: options.firmwareOwnerConInTest,
                                              stage11AgentProbeTest: options.stage11AgentProbeTest)
            input = try options.inputFD.map { try InputHostChannel(fd: $0, trace: false, protocolVersion: options.inputVersion) }
        } catch {
            fputs("od-vmhost: control-v2: \(error)\n", stderr)
            return VMHostExitStatus.usage
        }
        var agentConfiguration = AgentService.Configuration()
        if let timeout = options.agentTestShutdownTimeoutMs { agentConfiguration.shutdownTimeoutMs = timeout }
        // VM_BUNDLE 2.1: the lock is taken at process start, before HELLO; the outcome is reported instead of READY.
        var lock: BundleLock?
        var lockFailure: BundleLockFailure?
        do {
            lock = try BundleLock.acquire(bundlePath: options.bundlePath)
        } catch let failure as BundleLockFailure {
            lockFailure = failure
        } catch {
            lockFailure = .io(EIO)
        }
        // Profile 128 exists only with a helper and only with the lock held: the child inherits the lock (`--lock-fd`).
        var windows: WindowsMachineRunner?
        if lockFailure == nil, let helper = options.windowsHelperPath ?? WindowsMachineRunner.siblingHelperPath(),
           WindowsMachineRunner.isExecutableFile(helper) {
            var configuration = WindowsMachineRunner.Configuration(helperPath: helper, bundlePath: options.bundlePath)
            configuration.lockDescriptor = lock?.fd
            configuration.com1Completion = options.windowsInstallTestCOM1Completion
            configuration.firmwarePath = options.windowsFirmwarePath ?? WindowsMachineRunner.bundledFirmwarePath()
            if let grace = options.windowsStopGraceMs { configuration.stopGraceSeconds = Double(grace) / 1000 }
            configuration.displayFD = options.displayFD
            configuration.usbStorageFD = options.usbStorageFD
            windows = WindowsMachineRunner(configuration: configuration)
        }
        // INPUT_TRANSPORT_V2 ACCEPT carries GUEST_DELIVERY, which depends on the profile: with a helper it waits for CONFIGURE.
        input?.defersAcceptUntilConfigured = windows != nil
        let runner = ProfileRouter(display: displayRunner, windows: windows)
        let lifecycle = Lifecycle(runner: runner, lockFailure: lockFailure, hostMemoryBytes: physicalMemoryBytes(),
                                  bundlePath: options.bundlePath, hasDetachedAgentInjection: options.agentTestFD != nil,
                                  allowStage11AgentProbe: options.stage11AgentProbeTest,
                                  agentConfiguration: agentConfiguration, enableFileDrop: true, windows: windows, natMAC: options.natMAC)
        let connection = ControlV2Connection(fd: socketFD, lifecycle: lifecycle, runner: runner, input: input,
                                             agent: nil, agentChannel: nil, startupAgentFactory: agentFactory,
                                             startupAgentFD: options.agentTestFD, agentConfiguration: agentConfiguration)
        let status = connection.run()
        runner.teardown()
        lifecycle.closeAttachedDescriptors()
        lock?.release()
        return status
    }
}

final class ControlV2Connection {
    /// Room kept free in the output queue before the next request is taken: the largest answer of one request is a
    /// STATE_CHANGED and a fatal ERROR (at most 28 + 304 bytes).
    private static let responseReserve = 1_024
    private static let pollTickNs: UInt64 = 1_000_000_000 / 60
    private static let statsIntervalNs = UInt64(ControlV2.statsIntervalMs) * 1_000_000
    /// `output_drain_timeout` (section 12.2).
    private static let drainTimeoutNs: UInt64 = 5_000_000_000

    private let fd: Int32
    private let lifecycle: Lifecycle
    private let runner: ConnectionRunner
    private let input: InputHostChannel?
    private var agent: AgentService?
    private var lastAgentCapabilities: UInt32?
    private var lastAgentCapabilityRevision: UInt64?
    private var agentChannel: TestAgentChannel?
    private let startupAgentFactory: ((Int32) throws -> TestAgentChannel)?
    private var startupAgentFD: Int32?
    private let agentConfiguration: AgentService.Configuration
    private var decoder = ControlV2Decoder(direction: .towardHost)
    private var outgoing: [UInt8] = []
    /// The 1000 ms of STATS has run out; the frame itself is built when it is put in the output queue (`flushOutput`).
    private var statsDue = false
    private var exitStatus: Int32?
    private var endOfStream = false
    private var nextTickNs: UInt64 = 0
    private var nextStatsNs: UInt64?
    private var drainStalledSinceNs: UInt64?

    init(fd: Int32, lifecycle: Lifecycle, runner: ConnectionRunner, input: InputHostChannel?, agent: AgentService?,
         agentChannel: TestAgentChannel?, startupAgentFactory: ((Int32) throws -> TestAgentChannel)? = nil,
         startupAgentFD: Int32? = nil, agentConfiguration: AgentService.Configuration = AgentService.Configuration()) {
        self.fd = fd
        self.lifecycle = lifecycle
        self.runner = runner
        self.input = input
        self.agent = agent
        self.agentChannel = agentChannel
        self.startupAgentFactory = startupAgentFactory
        self.startupAgentFD = startupAgentFD
        self.agentConfiguration = agentConfiguration
    }

    func run() -> Int32 {
        while true {
            let now = monotonicNs()
            if let status = processFrames() { return finish(status) }
            if let status = tickProfile(now: now) { return finish(status) }
            serviceWindows()
            releaseInputAcceptIfReady()
            serviceAgent()
            publishAgentCapabilitiesIfChanged()
            while exitStatus == nil, let frame = lifecycle.takeDropStatus(fitting: max(0, ControlV2.outputQueueLimit - Self.responseReserve - outgoing.count)) {
                outgoing.append(contentsOf: frame)
            }
            scheduleStats(now: now)
            if let status = flushOutput(now: now) { return finish(status) }
            if endOfStream, !decoder.hasPendingFrames, exitStatus == nil {
                do {
                    try decoder.endOfStream()
                    exitStatus = lifecycle.statusOnEndOfStream()
                } catch {
                    fputs("od-vmhost: control-v2: \(error)\n", stderr)
                    return finish(VMHostExitStatus.protocolError)
                }
            }
            if let status = exitStatus, outgoing.isEmpty { return finish(status) }

            var descriptors = [pollfd(fd: fd, events: controlPollEvents(), revents: 0)]
            var displayIndex: Int?
            if runner.displayDescriptor != nil, runner.displayPollEvents != 0, let displayFD = runner.displayDescriptor {
                displayIndex = descriptors.count
                descriptors.append(pollfd(fd: displayFD, events: runner.displayPollEvents, revents: 0))
            }
            var inputIndex: Int?
            if let input, input.isOpen {
                inputIndex = descriptors.count
                descriptors.append(pollfd(fd: input.fd, events: input.pollEvents, revents: 0))
            }
            var agentIndex: Int?
            if let agentChannel, agentChannel.guestSideOpen {
                agentIndex = descriptors.count
                descriptors.append(pollfd(fd: agentChannel.fd, events: agentChannel.pollEvents, revents: 0))
            }
            let timeout = pollTimeoutMs(now: monotonicNs())
            let ready = Darwin.poll(&descriptors, nfds_t(descriptors.count), timeout)
            if ready < 0 {
                if errno == EINTR { continue }
                fputs("od-vmhost: control-v2: poll failed errno \(errno)\n", stderr)
                return finish(VMHostExitStatus.transportLost)
            }
            if let input {
                let events = inputIndex.map { descriptors[$0].revents } ?? 0
                input.service(revents: events, nowNs: monotonicNs()) { runner.currentInputMode() }
                releaseInputAcceptIfReady()
                if runner.hasInputOwner {
                    input.drainToOwner(enabled: lifecycle.state == .running, mode: { runner.currentInputMode() },
                                       submit: { runner.submitOwnerInput($0, mode: $1) },
                                       serviceOwner: { runner.serviceOwnerSafePoint() },
                                       pauseWhen: { runner.pauseOwnerInputDrain })
                }
            }
            if let displayIndex { runner.serviceDisplay(revents: descriptors[displayIndex].revents) }
            if let agentIndex, let status = pumpAgentGuestSide(revents: descriptors[agentIndex].revents) { return finish(status) }
            if descriptors[0].revents & Int16(POLLIN | POLLHUP | POLLERR) != 0, canRead {
                if let status = receive() { return finish(status) }
            } else if descriptors[0].revents & Int16(POLLERR | POLLNVAL) != 0 {
                fputs("od-vmhost: control-v2: control socket error\n", stderr)
                return finish(VMHostExitStatus.transportLost)
            }
        }
    }

    /// Teardown at the end of the mode: a last non-blocking flush, then the caller destroys the session and releases the lock.
    private func finish(_ status: Int32) -> Int32 {
        _ = flushOutput(now: monotonicNs(), final: true)
        decoder.discard()
        var finalStatus = status
        do {
            try lifecycle.closeAgent()
        } catch {
            fputs("od-vmhost: control-v2: agent channel release: \(error)\n", stderr)
            finalStatus = VMHostExitStatus.failed
        }
        agentChannel?.close()
        agentChannel = nil
        if let startupAgentFD {
            Darwin.close(startupAgentFD)
            self.startupAgentFD = nil
        }
        return finalStatus
    }

    // MARK: requests

    private var canRead: Bool {
        exitStatus == nil && !endOfStream && !decoder.hasPendingFrames && outgoing.count + Self.responseReserve <= ControlV2.outputQueueLimit
    }

    private func controlPollEvents() -> Int16 {
        var events: Int16 = 0
        if canRead { events |= Int16(POLLIN) }
        if !outgoing.isEmpty { events |= Int16(POLLOUT) }
        return events
    }

    /// Takes complete frames while the output queue has room (backpressure, section 12.2): a full queue stops the reading of requests.
    private func processFrames() -> Int32? {
        while exitStatus == nil, outgoing.count + Self.responseReserve <= ControlV2.outputQueueLimit {
            do {
                guard let received = try decoder.nextFrame() else { return nil }
                if !lifecycle.helloSeen {
                    try lifecycle.validateInitialHello(received)
                    if !lifecycle.hasLockFailure, let startupAgentFactory, let startupAgentFD {
                        self.startupAgentFD = nil // Ownership transfers to the factory, which closes the fd on init failure.
                        do {
                            let channel = try startupAgentFactory(startupAgentFD)
                            let service = AgentService(channel: channel, configuration: agentConfiguration)
                            agentChannel = channel
                            agent = service
                            lifecycle.installAgent(service)
                        } catch let failure as AgentChannelStartupFailure {
                            let output: LifecycleOutput
                            switch failure {
                            case .io(let function, let errno):
                                output = lifecycle.startupIOFailure(function: function, errno: errno)
                            case .abi(let function, let status), .invalidOutput(let function, let status):
                                output = lifecycle.hostFailure(detail: "\(function) failed during startup (status \(status))")
                            }
                            for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
                            exitStatus = output.exitStatus
                            return nil
                        }
                    }
                }
                let output = try lifecycle.handle(received)
                for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
                if let status = output.exitStatus { exitStatus = status }
            } catch {
                fputs("od-vmhost: control-v2: \(error)\n", stderr)
                return VMHostExitStatus.protocolError
            }
        }
        return nil
    }

    /// One recvmsg of at most the room of one frame; a descriptor may arrive only with the first byte of an ATTACH_RESOURCE.
    ///
    /// The ancillary buffer holds many descriptors, and every descriptor that arrives is collected and closed unless exactly one
    /// came without truncation: no outcome leaves a descriptor open that the protocol did not ask for (section 8).
    private func receive() -> Int32? {
        var data = [UInt8](repeating: 0, count: ControlV2.maxFrameLength - decoder.bufferedPartialBytes)
        var control = [UInt8](repeating: 0, count: Self.ancillaryCapacity)
        var received = 0
        var flags: Int32 = 0
        var descriptors: [Int32] = []
        var violation: String?
        while true {
            descriptors.removeAll()
            violation = nil
            received = data.withUnsafeMutableBytes { dataBuffer in
                control.withUnsafeMutableBytes { controlBuffer in
                    var iov = iovec(iov_base: dataBuffer.baseAddress, iov_len: dataBuffer.count)
                    return withUnsafeMutablePointer(to: &iov) { iovPointer in
                        var header = msghdr()
                        header.msg_iov = iovPointer
                        header.msg_iovlen = 1
                        header.msg_control = controlBuffer.baseAddress
                        header.msg_controllen = socklen_t(controlBuffer.count)
                        let count = Darwin.recvmsg(fd, &header, Int32(MSG_DONTWAIT))
                        flags = header.msg_flags
                        if count >= 0 {
                            violation = Self.collectDescriptors(from: UnsafeRawBufferPointer(controlBuffer),
                                                                length: Int(header.msg_controllen), into: &descriptors)
                        }
                        return count
                    }
                }
            }
            if received < 0, errno == EINTR { continue }
            break
        }
        let receiveErrno = errno
        for descriptor in descriptors { _ = fcntl(descriptor, F_SETFD, FD_CLOEXEC) } // before anything else (section 8)
        if received < 0 {
            for descriptor in descriptors { Darwin.close(descriptor) }
            if receiveErrno == EAGAIN || receiveErrno == EWOULDBLOCK { return nil }
            fputs("od-vmhost: control-v2: recvmsg errno \(receiveErrno)\n", stderr)
            return VMHostExitStatus.transportLost
        }
        if flags & Int32(MSG_CTRUNC) != 0 || violation != nil || descriptors.count > 1 {
            for descriptor in descriptors { Darwin.close(descriptor) }
            let reason = violation ?? (flags & Int32(MSG_CTRUNC) != 0 ? "ancillary data truncated" : "\(descriptors.count) descriptors in one message")
            fputs("od-vmhost: control-v2: \(ControlV2FatalError.descriptor(reason))\n", stderr)
            return VMHostExitStatus.protocolError
        }
        if received == 0 {
            for descriptor in descriptors { Darwin.close(descriptor) }
            endOfStream = true
            return nil
        }
        decoder.append(Array(data[..<received]), descriptor: descriptors.first)
        return nil
    }

    /// Room for 64 descriptors: far above the one the protocol allows, so that surplus descriptors are seen and closed here.
    private static let ancillaryCapacity = 12 + 64 * MemoryLayout<Int32>.size

    /// Walks every `cmsghdr` of the buffer (CMSG_FIRSTHDR / CMSG_NXTHDR of Darwin: header 12 bytes, 4-byte alignment) and appends
    /// all descriptors of `SCM_RIGHTS` messages. Returns a text when something else is there or the chain is malformed.
    private static func collectDescriptors(from buffer: UnsafeRawBufferPointer, length: Int, into descriptors: inout [Int32]) -> String? {
        let headerSize = 12
        var violation: String?
        var offset = 0
        while offset + headerSize <= min(length, buffer.count) {
            let size = Int(buffer.loadUnaligned(fromByteOffset: offset, as: UInt32.self))
            let level = buffer.loadUnaligned(fromByteOffset: offset + 4, as: Int32.self)
            let type = buffer.loadUnaligned(fromByteOffset: offset + 8, as: Int32.self)
            guard size >= headerSize, offset + size <= min(length, buffer.count) else {
                // Collect whatever whole descriptors are still visible, so that the caller closes them too.
                let limit = min(length, buffer.count)
                if level == SOL_SOCKET, type == SCM_RIGHTS {
                    var position = offset + headerSize
                    while position + MemoryLayout<Int32>.size <= limit {
                        descriptors.append(buffer.loadUnaligned(fromByteOffset: position, as: Int32.self))
                        position += MemoryLayout<Int32>.size
                    }
                }
                return violation ?? "malformed ancillary data"
            }
            if level == SOL_SOCKET, type == SCM_RIGHTS {
                var position = offset + headerSize
                while position + MemoryLayout<Int32>.size <= offset + size {
                    descriptors.append(buffer.loadUnaligned(fromByteOffset: position, as: Int32.self))
                    position += MemoryLayout<Int32>.size
                }
            } else {
                violation = "unexpected ancillary data"
            }
            offset += (size + 3) & ~3
        }
        return violation
    }

    // MARK: profile, stats, output

    /// The guest runs in `running` and while it shuts down (`shutting_down`).
    private var profileRuns: Bool { lifecycle.state == .running || lifecycle.state == .shuttingDown }

    private func tickProfile(now: UInt64) -> Int32? {
        guard exitStatus == nil, profileRuns, runner.isPolling, now >= nextTickNs else { return nil }
        nextTickNs = now + Self.pollTickNs
        do {
            try runner.pollOnce()
        } catch {
            // A failed ABI call leaves the session in an unknown state: `failed`, a fatal ERROR, status 6 (section 7.1).
            fputs("od-vmhost: control-v2: \(error)\n", stderr)
            let output = lifecycle.hostFailure(detail: "\(error)")
            for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
            exitStatus = output.exitStatus
        }
        return nil
    }

    /// The child process of profile 128: PROGRESS and INSTALL_PHASE of a preparation, the phases and the end of a run
    /// (`Lifecycle.serviceWindows`). Frames are appended in order; nothing else is done here.
    private func serviceWindows() {
        guard exitStatus == nil else { return }
        let output = lifecycle.serviceWindows()
        for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
        if let status = output.exitStatus { exitStatus = status }
    }

    /// INPUT_TRANSPORT_V2 ACCEPT waits for `CONFIGURE` when the process has the helper of profile 128 (GUEST_DELIVERY follows the profile).
    private func releaseInputAcceptIfReady() {
        guard let input, input.isAcceptPending, let delivery = lifecycle.guestDelivery else { return }
        input.releaseAccept(guestDelivery: delivery)
    }

    /// The agent service (S11-22): reads the channel, answers, runs its timers; a shutdown outcome becomes the answer of the
    /// `SHUTDOWN` in flight. A failure of the channel ABI is a host failure (`failed`, status 6), not a guest error.
    private func serviceAgent() {
        guard exitStatus == nil, let agent = lifecycle.activeAgentService ?? agent else { return }
        do {
            let outcomes = try agent.service()
            try lifecycle.serviceFileDrops()
            lifecycle.stage11AgentProbeReadinessIfNeeded()
            for outcome in outcomes {
                let output = lifecycle.agentShutdownFinished(outcome)
                for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
                if let status = output.exitStatus { exitStatus = status }
            }
            publishAgentCapabilitiesIfChanged()
            if exitStatus == nil, (lifecycle.state == .running || lifecycle.state == .paused),
               let clipboard = agent.pendingClipboardChange {
                let frame = ControlV2Frame(response: .clipboardChanged(clipboard.encoded()), requestID: 0)
                let encoded = frame.encoded()
                if outgoing.count + encoded.count + Self.responseReserve <= ControlV2.outputQueueLimit {
                    outgoing.append(contentsOf: encoded)
                    _ = agent.takeClipboardChange()
                }
            }
            try agentChannel?.drainToSocket()
        } catch {
            fputs("od-vmhost: control-v2: agent channel: \(error)\n", stderr)
            let output = lifecycle.hostFailure(detail: "agent channel: \(error)")
            for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
            exitStatus = output.exitStatus
        }
    }

    /// Advertises a fresh snapshot only while a machine session is live. STOP/EOF use the existing terminal ordering and
    /// the client resets its local capability state when it observes the stopped transition or process exit.
    private func publishAgentCapabilitiesIfChanged() {
        guard lifecycle.state == .running || lifecycle.state == .paused else { return }
        let service = lifecycle.activeAgentService ?? agent
        let bits = service?.advertisedControlBits ?? 0
        let revision = service?.capabilityEventRevision ?? 0
        guard bits != lastAgentCapabilities || revision != lastAgentCapabilityRevision else { return }
        let frame = ControlV2Frame(response: .agentCapabilities(bits), requestID: 0).encoded()
        guard outgoing.count + frame.count + Self.responseReserve <= ControlV2.outputQueueLimit else { return }
        outgoing.append(contentsOf: frame)
        lastAgentCapabilities = bits
        lastAgentCapabilityRevision = revision
    }

    /// TEST-ONLY guest side of `--agent-test-inject`: bytes of the smoke socket into the channel, host bytes back.
    private func pumpAgentGuestSide(revents: Int16) -> Int32? {
        guard exitStatus == nil, let agentChannel else { return nil }
        do {
            try agentChannel.pumpGuestSide(revents: revents)
        } catch {
            fputs("od-vmhost: control-v2: agent channel: \(error)\n", stderr)
            let output = lifecycle.hostFailure(detail: "agent channel: \(error)")
            for frame in output.frames { outgoing.append(contentsOf: frame.encoded()) }
            exitStatus = output.exitStatus
        }
        return nil
    }

    /// STATS at most once per 1000 ms, only in `running` and `paused` (section 6.6). This only notes that the interval has run out:
    /// the frame is built, with the state of that moment, and the next 1000 ms are counted from the moment it is put in the output
    /// queue (`flushOutput`), so two STATS are never closer than 1000 ms in the queue.
    private func scheduleStats(now: UInt64) {
        guard exitStatus == nil, lifecycle.state == .running || lifecycle.state == .paused else {
            nextStatsNs = nil
            statsDue = false
            return
        }
        guard let due = nextStatsNs else {
            nextStatsNs = now + Self.statsIntervalNs
            return
        }
        if now >= due { statsDue = true }
    }

    /// Writes what the non-blocking socket takes. nil = go on; a status ends the mode (transport lost, or the queue did not drain
    /// for `output_drain_timeout`, section 12.2).
    private func flushOutput(now: UInt64, final: Bool = false) -> Int32? {
        if statsDue, outgoing.isEmpty, exitStatus == nil, lifecycle.state == .running || lifecycle.state == .paused {
            let stats = ControlV2Stats(state: lifecycle.state.rawValue, pollCount: runner.pollCount,
                                       framesPublished: runner.framesPublished, rssBytes: residentSetSizeBytes())
            outgoing = ControlV2Frame(response: .stats(stats), requestID: 0).encoded()
            statsDue = false
            nextStatsNs = monotonicNs() + Self.statsIntervalNs // counted from the moment of queueing
        }
        var progressed = false
        while !outgoing.isEmpty {
            let count = outgoing.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
            if count > 0 {
                outgoing.removeFirst(count)
                progressed = true
                continue
            }
            if count < 0, errno == EINTR { continue }
            if count < 0, errno == EAGAIN || errno == EWOULDBLOCK { break }
            if !final { fputs("od-vmhost: control-v2: send errno \(errno)\n", stderr) }
            return VMHostExitStatus.transportLost
        }
        if outgoing.isEmpty || progressed {
            drainStalledSinceNs = outgoing.isEmpty ? nil : now
        } else if drainStalledSinceNs == nil {
            drainStalledSinceNs = now
        }
        if let since = drainStalledSinceNs, !final, now >= since + Self.drainTimeoutNs {
            fputs("od-vmhost: control-v2: output queue did not drain\n", stderr)
            return VMHostExitStatus.transportLost
        }
        return nil
    }

    private func pollTimeoutMs(now: UInt64) -> Int32 {
        var deadlines: [UInt64] = []
        if exitStatus == nil, profileRuns, runner.isPolling { deadlines.append(nextTickNs) }
        if exitStatus == nil, let agentDue = agent?.nextDeadlineNs() { deadlines.append(agentDue) }
        if let nextStatsNs, !statsDue { deadlines.append(nextStatsNs) }
        if let since = drainStalledSinceNs { deadlines.append(since + Self.drainTimeoutNs) }
        var timeout: Int32 = -1
        if let earliest = deadlines.min() {
            let remaining = earliest > now ? (earliest - now + 999_999) / 1_000_000 : 0
            timeout = Int32(min(remaining, 1_000))
        }
        if lifecycle.hasDropWorker { timeout = timeout < 0 ? 100 : min(timeout, 100) }
        // A preparation or a run of the child: its lines are read by a thread and taken here, so the loop wakes in time.
        if lifecycle.windowsBusy { timeout = timeout < 0 ? 20 : min(timeout, 20) }
        // A record that the pipe of the executor did not take is offered again soon.
        if let input, runner.hasInputOwner, !input.queue.records.isEmpty { timeout = timeout < 0 ? 5 : min(timeout, 5) }
        if let input, let due = input.pollTimeoutMs(nowNs: now) { timeout = timeout < 0 ? due : min(timeout, due) }
        return timeout
    }
}
