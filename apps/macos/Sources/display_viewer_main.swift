import AppKit
import CoreGraphics
import Darwin
import Dispatch
import Foundation
import ODDisplay
#if canImport(ODShared)
import ODShared
#endif

// S11-10: DisplayWindow, MetalPresenter and InputChannel are the target ODDisplay (shared with the application); this file stays the viewer.
// S10-07 display viewer: entry point. Starts VMHost with the shared launch code (VMHostLaunch.swift) in the
// TEST-ONLY mode `--display-smoke pattern` (S10-04/S10-06 profile OD_DISPLAY_PROFILE_TEST_PATTERN) or, with `--profile probe`,
// `--display-smoke probe` (S10-09 profile OD_DISPLAY_PROFILE_STAGE10_PROBE: VMHost runs the own guest probe of S10-08) and shows
// the frames of FRAME_TRANSPORT_V1.md in a Metal window, or, with `--dump-frame PATH`, renders offscreen
// without any window and writes the raw frame (B, G, R, X rows, stride = width * 4).
//
// usage: display-viewer --vmhost PATH [--profile pattern|probe|graphics-a|graphics-b|graphics-x86-a|graphics-x86-b|graphics-x86-a-alt|graphics-x86-b-red|graphics-x86-b-reversed|graphics-x86-ddi|graphics-x86-ddi-recovery]
//   [--dump-frame PATH | --dump-drawable PATH] [--dump-size WxH] [--backing-scale S]
//   [--dump-screen1 PATH --screens 2] [--pixel-exact] [--input-channel] [--timeout-ms N] [--close-after-ms N]
// S10-15 `--window-lifecycle-smoke` (test-only): profile-4 two-screen AppKit window creation, frame, close and teardown assertions.
//
// S10-24 `--watch-ms N` (test-only, offscreen, no window, no dump): prints one `viewer-state: ...` line for every change of the
// reader state of screen 0 until the connection ends or N ms have passed, then stops VMHost and prints one `viewer-end: ...` line.
// It is the observable UI state for tests/system/display_failure_smoke.py; the state names are those of FRAME_TRANSPORT_V1.md 7.2.
// The profile flag is for smoke use only: `pattern` (default) or `probe` (one screen only; the frame appears after the guest has run).
//
// S10-11 presentation: by default the frame is scaled with its aspect ratio kept (letterbox/pillarbox, plain background
// margins, nearest-neighbour sampling); `--pixel-exact` draws 1 guest pixel as 1 physical pixel, centred. For the offscreen
// dump, `--dump-size WxH` is the LOGICAL window size in points (default: the frame size) and `--backing-scale S` the
// backing scale factor (default 1), so the dumped drawable is round(W*S) x round(H*S) physical pixels, as for a window.
// Without both options the dump has the frame size and is the 1:1 reference dump.
//
// S10-14 cursor: the reader accepts CURSOR notifications and the presenter draws the cursor over the frame (FRAME_TRANSPORT_V1.md 10.8).
// The profile of this smoke never writes the cursor registers, so no cursor arrives from VMHost. `--dump-cursor-test X,Y,HX,HY,E`
// (test-only, offscreen only) therefore injects a synthetic accepted cursor state into the presenter after the frame is shown:
// a fixed 4x4 BGRA8888_PREMUL image (formula in tests/system/cursor_overlay_smoke.py), hotspot (HX, HY), position (X, Y), enabled E.
// It exercises the real upload and draw path; the transport and the device are not involved. It is not used in the normal path.
//
// S10-16 `--input-channel` (window mode only): a second socketpair (descriptor 4 in VMHost, `--input-fd 4`) carries the input
// channel of protocols/control/INPUT_TRANSPORT_V1.md. The window then collects mouse, wheel and keyboard events and
// sends them to VMHost's bounded queue. There is NO delivery to the guest (GUEST_DELIVERY = 0, shown in the window subtitle).
// Without the flag no second socketpair is made and VMHost gets no `--input-fd`: the launch is exactly the S10-07 one.

private enum ViewerError: Error, CustomStringConvertible {
    case usage(String)
    case metal(String)
    case state(String)
    case vmhost(String)
    case io(String)

    var description: String {
        switch self {
        case let .usage(text):
            return "\(text)\nusage: display-viewer --vmhost PATH [--profile pattern|probe] [--dump-frame PATH [--dump-size WxH] [--backing-scale S] [--dump-cursor-test X,Y,HX,HY,E[,T]]] [--dump-screen1 PATH --screens 2] [--pixel-exact] [--input-channel] [--watch-ms N] [--timeout-ms N] [--close-after-ms N]"
        case let .metal(text): return "Metal: \(text)"
        case let .state(text): return "viewer state: \(text)"
        case let .vmhost(text): return "VMHost: \(text)"
        case let .io(text): return "I/O: \(text)"
        }
    }
}

private struct ViewerConfig {
    private static let graphicsProfileScenes = [
        "graphics-a": 1,
        "graphics-b": 2,
        "graphics-x86-a": 3,
        "graphics-x86-b": 4,
        "graphics-x86-a-alt": 5,
        "graphics-x86-b-red": 6,
        "graphics-x86-b-reversed": 7,
        "graphics-x86-ddi": 8,
        "graphics-x86-ddi-recovery": 9,
    ]

    var vmhost: String
    var profile = "pattern"
    var benchmarkImage: String?
    var benchmarkWidth: UInt32?
    var benchmarkHeight: UInt32?
    var benchmarkSamples = 20
    var benchmarkProgress = false
    /// S10-15, test-only: 1 (default) or 2 screens; 2 starts VMHost with profile 4 (DISPLAY_HOST_ABI_V1.md, section 10).
    var screens = 1
    /// S10-15, test-only: which screen the offscreen dump renders (1 needs `--screens 2`).
    var dumpScreen = 0
    var dumpPath: String?
    var dumpDrawablePath: String?
    /// S10-15, test-only paired dump; used with --dump-frame and --screens 2.
    var dumpScreen1Path: String?
    /// S10-24, test-only: watch the reader state for this long (see the header comment).
    var watchMs: UInt64?
    var timeoutMs: UInt64 = 10_000
    var closeAfterMs: UInt64?
    var windowLifecycleSmoke = false
    var windowLifecyclePrimaryFirst = false
    var pixelExact = false
    var inputChannel = false
    var dumpLogicalSize: (width: Int, height: Int)?
    var backingScale = 1.0
    /// Test-only synthetic cursor (see the header comment): position, hotspot, enabled.
    var cursorTest: (x: Int, y: Int, hotX: Int, hotY: Int, enabled: Bool, translucent: Bool)?

    var mode: PresentMode { pixelExact ? .pixelExact : .fit }
    var isDDIProfile: Bool { profile == "graphics-x86-ddi" || profile == "graphics-x86-ddi-recovery" }
    var graphicsScene: Int? { Self.graphicsProfileScenes[profile] }

    static func parse(_ args: [String]) throws -> ViewerConfig {
        var values: [String: String] = [:]
        var index = 0
        var pixelExact = false
        var inputChannel = false
        var benchmarkProgress = false
        var windowLifecycleSmoke = false
        var windowLifecyclePrimaryFirst = false
        while index < args.count {
            if args[index] == "--pixel-exact" {
                pixelExact = true
                index += 1
                continue
            }
            if args[index] == "--input-channel" {
                inputChannel = true
                index += 1
                continue
            }
            if args[index] == "--benchmark-progress" {
                benchmarkProgress = true
                index += 1
                continue
            }
            if args[index] == "--window-lifecycle-smoke" {
                windowLifecycleSmoke = true
                index += 1
                continue
            }
            if args[index] == "--window-lifecycle-primary-first" {
                windowLifecyclePrimaryFirst = true
                index += 1
                continue
            }
            guard args[index].hasPrefix("--"), index + 1 < args.count else {
                throw ViewerError.usage("bad argument \(args[index])")
            }
            values[String(args[index].dropFirst(2))] = args[index + 1]
            index += 2
        }
        let known: Set<String> = [
            "vmhost", "profile", "dump-frame", "dump-drawable", "dump-screen1", "timeout-ms", "close-after-ms", "dump-size", "backing-scale", "screens", "dump-screen",
            "dump-cursor-test", "watch-ms", "benchmark-image", "benchmark-width", "benchmark-height", "benchmark-samples",
        ]
        if let unknown = values.keys.first(where: { !known.contains($0) }) {
            throw ViewerError.usage("unknown option --\(unknown)")
        }
        guard let vmhost = values["vmhost"] else { throw ViewerError.usage("--vmhost is required") }
        var config = ViewerConfig(vmhost: vmhost)
        if let text = values["screens"] {
            guard text == "1" || text == "2" else { throw ViewerError.usage("bad --screens (1 or 2)") }
            config.screens = Int(text) ?? 1
        }
        if let text = values["dump-screen"] {
            guard text == "0" || text == "1" else { throw ViewerError.usage("bad --dump-screen (0 or 1)") }
            config.dumpScreen = Int(text) ?? 0
            guard config.dumpScreen == 0 || config.screens == 2 else {
                throw ViewerError.usage("--dump-screen 1 needs --screens 2")
            }
        }
        if let profile = values["profile"] {
            var supported = profile == "pattern" || profile == "probe" || profile == "benchmark"
#if OD_GRAPHICS_LAB
            supported = supported || Self.graphicsProfileScenes[profile] != nil
#endif
            guard supported else {
                throw ViewerError.usage("unsupported --profile \(profile) (`pattern`, `probe`, or `benchmark`)")
            }
            guard profile == "pattern" || config.screens == 1 || config.screens == 2 else {
                throw ViewerError.usage("--profile \(profile) does not support the requested screen count")
            }
            config.profile = profile
            if config.isDDIProfile {
                config.timeoutMs = 180_000
            }
        }
        config.benchmarkImage = values["benchmark-image"]
        config.benchmarkProgress = benchmarkProgress
        if let text = values["benchmark-width"] { config.benchmarkWidth = UInt32(text) }
        if let text = values["benchmark-height"] { config.benchmarkHeight = UInt32(text) }
        if let text = values["benchmark-samples"] {
            guard let samples = Int(text), (1...100).contains(samples) else { throw ViewerError.usage("bad --benchmark-samples (1...100)") }
            config.benchmarkSamples = samples
        }
        if config.profile == "benchmark" {
            guard let image = config.benchmarkImage, !image.isEmpty,
                  let width = config.benchmarkWidth, let height = config.benchmarkHeight,
                  width > 0, width <= 4096, height > 0, height <= 2304,
                  values["dump-frame"] == nil, !inputChannel, config.screens == 1,
                  values["watch-ms"] == nil, values["dump-screen1"] == nil else {
                throw ViewerError.usage("benchmark needs --benchmark-image PATH --benchmark-width W --benchmark-height H, one live window, and no dump/input/watch")
            }
        } else if config.benchmarkImage != nil || config.benchmarkWidth != nil || config.benchmarkHeight != nil ||
                    values["benchmark-samples"] != nil || benchmarkProgress {
            throw ViewerError.usage("benchmark options require --profile benchmark")
        }
        config.dumpPath = values["dump-frame"]
        config.dumpDrawablePath = values["dump-drawable"]
        config.dumpScreen1Path = values["dump-screen1"]
        if config.dumpScreen1Path != nil {
            guard config.dumpPath != nil, config.screens == 2, values["dump-screen"] == nil else {
                throw ViewerError.usage("--dump-screen1 needs --dump-frame and --screens 2; do not combine with --dump-screen")
            }
            guard let screen0Path = config.dumpPath, let screen1Path = config.dumpScreen1Path,
                  !outputPathsAlias(screen0Path, screen1Path) else {
                throw ViewerError.usage("paired dump output paths must resolve to distinct files")
            }
            guard !inputChannel, values["dump-size"] == nil, values["backing-scale"] == nil,
                  values["dump-cursor-test"] == nil else {
                throw ViewerError.usage("--dump-screen1 supports only an unscaled paired frame dump")
            }
        }
        if let text = values["watch-ms"] {
            guard let value = UInt64(text), value > 0, value <= 600_000 else { throw ViewerError.usage("bad --watch-ms (1...600000)") }
            guard config.dumpPath == nil, !inputChannel, config.screens == 1 else {
                throw ViewerError.usage("--watch-ms is offscreen, one screen, without --dump-frame and --input-channel")
            }
            config.watchMs = value
        }
        config.pixelExact = pixelExact
#if OD_GRAPHICS_LAB
        if let scene = config.graphicsScene {
            guard config.screens == 1, !inputChannel, config.dumpScreen == 0,
                  config.dumpScreen1Path == nil, config.watchMs == nil, !windowLifecycleSmoke,
                  values["dump-size"] == nil, values["backing-scale"] == nil,
                  values["dump-cursor-test"] == nil, values["close-after-ms"] == nil,
                  (config.dumpDrawablePath != nil) != (config.dumpPath != nil) else {
                throw ViewerError.usage("graphics scene \(scene) needs exactly one dump output and no input, screen, or timing hooks")
            }
            if config.dumpDrawablePath != nil {
                config.pixelExact = true
            } else if config.dumpPath != nil {
                config.pixelExact = true
                config.dumpLogicalSize = (800, 600)
            }
        }
        if config.dumpDrawablePath != nil && config.graphicsScene == nil {
            throw ViewerError.usage("--dump-drawable needs a graphics-lab profile")
        }
#else
        if config.dumpDrawablePath != nil {
            throw ViewerError.usage("--dump-drawable is available only in the OD_GRAPHICS_LAB build")
        }
#endif
        config.inputChannel = inputChannel
        config.windowLifecycleSmoke = windowLifecycleSmoke
        config.windowLifecyclePrimaryFirst = windowLifecyclePrimaryFirst
        if windowLifecycleSmoke {
            guard config.profile == "pattern" || (config.profile == "probe" && config.screens == 2),
                  config.dumpPath == nil, !inputChannel,
                  windowLifecyclePrimaryFirst ? config.screens == 2 : (config.screens == 1 || config.screens == 2),
                  config.watchMs == nil, values["dump-cursor-test"] == nil, values["dump-size"] == nil,
                  values["backing-scale"] == nil, values["close-after-ms"] == nil else {
                throw ViewerError.usage("--window-lifecycle-smoke needs profile pattern or two-screen probe and normal live window mode; primary-first needs two screens")
            }
        } else if windowLifecyclePrimaryFirst {
            throw ViewerError.usage("--window-lifecycle-primary-first needs --window-lifecycle-smoke")
        }
        if inputChannel, config.dumpPath != nil {
            throw ViewerError.usage("--input-channel needs the window mode (no --dump-frame)")
        }
        if values["dump-size"] != nil || values["backing-scale"] != nil {
            guard config.dumpPath != nil else {
                throw ViewerError.usage("--dump-size and --backing-scale need --dump-frame")
            }
        }
        if let text = values["dump-size"] {
            let parts = text.split(separator: "x", omittingEmptySubsequences: false)
            guard parts.count == 2, let width = Int(parts[0]), let height = Int(parts[1]),
                  width > 0, height > 0, width <= 16384, height <= 16384 else {
                throw ViewerError.usage("bad --dump-size \(text) (WxH, 1...16384)")
            }
            config.dumpLogicalSize = (width, height)
        }
        if let text = values["dump-cursor-test"] {
            guard config.dumpPath != nil else { throw ViewerError.usage("--dump-cursor-test needs --dump-frame") }
            let parts = text.split(separator: ",", omittingEmptySubsequences: false).map { Int($0) }
            guard parts.count == 5 || parts.count == 6, let x = parts[0], let y = parts[1], let hotX = parts[2],
                  let hotY = parts[3], let enabled = parts[4], (0...4095).contains(x), (0...2303).contains(y),
                  (0..<4).contains(hotX), (0..<4).contains(hotY), enabled == 0 || enabled == 1,
                  parts.count == 5 || parts[5] == 0 || parts[5] == 1 else {
                throw ViewerError.usage("bad --dump-cursor-test \(text) (X,Y,HX,HY,E[,T] with HX, HY in 0...3, E and T 0 or 1)")
            }
            config.cursorTest = (x, y, hotX, hotY, enabled == 1, parts.count == 6 && parts[5] == 1)
        }
        if let text = values["backing-scale"] {
            guard let value = Double(text), value >= 1, value <= 4 else {
                throw ViewerError.usage("bad --backing-scale \(text) (1...4)")
            }
            config.backingScale = value
        }
        if let text = values["timeout-ms"] {
            guard let value = UInt64(text), value > 0,
                  !config.isDDIProfile || value <= 180_000 else {
                throw ViewerError.usage("bad --timeout-ms (graphics-x86-ddi profiles maximum 180000)")
            }
            config.timeoutMs = value
        }
        if let text = values["close-after-ms"] {
            guard let value = UInt64(text) else { throw ViewerError.usage("bad --close-after-ms") }
            config.closeAfterMs = value
        }
        return config
    }
}

/// A running VMHost with the UI end of its socketpair wrapped in a FrameReader.
private final class ViewerSession {
    let reader: FrameReader
    /// One presenter per screen (S10-15). Index 0 is created with the session; index 1 only after its ANNOUNCE and only
    /// on the main thread, before the reader thread starts.
    private(set) var presenters: [MetalPresenter]
    var presenter: MetalPresenter { presenters[0] }
    /// S10-16: the UI end of the input socketpair; nil without `--input-channel`.
    let input: InputChannelUI?
    let benchmarkAck: BenchmarkPresentationAck?
    private let pid: pid_t
    private let windowLifecycleSmoke: Bool
    private let windowLifecycleTriggerFD: Int32?
    private(set) var lastFrameFingerprints: [Int: UInt64] = [:]

    private static func fnv64(_ bytes: UnsafeRawBufferPointer) -> UInt64 {
        var value: UInt64 = 14_695_981_039_346_656_037
        for byte in bytes {
            value ^= UInt64(byte)
            value = value &* 1_099_511_628_211
        }
        return value
    }

    init(config: ViewerConfig, presenter: MetalPresenter) throws {
        windowLifecycleSmoke = config.windowLifecycleSmoke
        // One presenter per configured screen, created before any frame can arrive (main thread).
        var presenters = [presenter]
        if config.screens == 2 { presenters.append(try MetalPresenter()) }
        self.presenters = presenters
        let sockets = try VMHostLaunch.makeSocketPair()
        var inputSockets: (parent: Int32, child: Int32)?
        var benchmarkSockets: (parent: Int32, child: Int32)?
        var lifecycleSockets: (parent: Int32, child: Int32)?
        if config.windowLifecycleSmoke && config.profile == "pattern" && config.screens == 2 && !config.windowLifecyclePrimaryFirst {
            do {
                lifecycleSockets = try VMHostLaunch.makeSocketPair()
            } catch {
                Darwin.close(sockets.parent)
                Darwin.close(sockets.child)
                throw error
            }
        }
        if config.inputChannel {
            do {
                inputSockets = try VMHostLaunch.makeSocketPair()
            } catch {
                Darwin.close(sockets.parent)
                Darwin.close(sockets.child)
                if let lifecycleSockets { Darwin.close(lifecycleSockets.parent); Darwin.close(lifecycleSockets.child) }
                throw error
            }
        }
        if config.profile == "benchmark" {
            do {
                benchmarkSockets = try VMHostLaunch.makeSocketPair()
            } catch {
                Darwin.close(sockets.parent)
                Darwin.close(sockets.child)
                if let inputSockets { Darwin.close(inputSockets.parent); Darwin.close(inputSockets.child) }
                if let lifecycleSockets { Darwin.close(lifecycleSockets.parent); Darwin.close(lifecycleSockets.child) }
                throw error
            }
        }
        let child: pid_t
        do {
            let extraArguments: [String]
            if config.profile == "benchmark", let image = config.benchmarkImage,
               let width = config.benchmarkWidth, let height = config.benchmarkHeight {
                extraArguments = ["--display-frame-benchmark", image, "--display-benchmark-width", String(width),
                                  "--display-benchmark-height", String(height), "--display-benchmark-samples", String(config.benchmarkSamples)]
                    + (config.benchmarkProgress ? ["--display-benchmark-progress"] : [])
            } else {
                extraArguments = ["--display-smoke", config.profile]
                    + (config.screens == 2 ? ["--display-screens", "2"] : [])
                    + (config.windowLifecycleSmoke && config.profile == "pattern" && config.screens == 2 && !config.windowLifecyclePrimaryFirst
                        ? ["--display-test-fault", "window-lifecycle"] : [])
            }
            child = try VMHostLaunch.spawnHelper(
                path: config.vmhost,
                extraArguments: extraArguments,
                parentFD: sockets.parent, childFD: sockets.child, input: inputSockets, inputVersion: 2,
                benchmarkAck: benchmarkSockets, windowLifecycleTrigger: lifecycleSockets)
        } catch {
            Darwin.close(sockets.parent)
            Darwin.close(sockets.child)
            if let inputSockets {
                Darwin.close(inputSockets.parent)
                Darwin.close(inputSockets.child)
            }
            if let benchmarkSockets { Darwin.close(benchmarkSockets.parent); Darwin.close(benchmarkSockets.child) }
            if let lifecycleSockets { Darwin.close(lifecycleSockets.parent); Darwin.close(lifecycleSockets.child) }
            throw error
        }
        pid = child
        Darwin.close(sockets.child) // the UI closes its copy of the VMHost end after spawn
        if let inputSockets {
            Darwin.close(inputSockets.child)
            input = try InputChannelUI(fd: inputSockets.parent, protocolVersion: 2)
        } else {
            input = nil
        }
        if let benchmarkSockets {
            Darwin.close(benchmarkSockets.child)
            benchmarkAck = BenchmarkPresentationAck(fd: benchmarkSockets.parent)
        } else {
            benchmarkAck = nil
        }
        if let lifecycleSockets {
            Darwin.close(lifecycleSockets.child)
            windowLifecycleTriggerFD = lifecycleSockets.parent
        } else {
            windowLifecycleTriggerFD = nil
        }
        reader = FrameReader(fd: sockets.parent)
        if config.profile == "benchmark" {
            reader.benchmarkSlotTextureObserver = { screen, frame, wall, cpu in
                guard screen == 0 else { return }
                fputs("S10_BENCH|slot_texture|gen=\(frame.generation)|slot_to_texture_ns=\(wall)|ui_copy_cpu_ns=\(cpu)\n", stderr)
            }
        }
        reader.start(announceTimeoutMs: config.timeoutMs)
    }

    /// State of screen 0 (the single-screen view and the dump); the connection state before any ANNOUNCE.
    var primaryState: FrameReaderState { reader.windowState(screen: 0) }

    /// One reader step: pump, then commit or discard the staged texture of each screen, and clear a screen's texture
    /// when that screen shows no frame. The cursor belongs to screen 0 (S10-14, 16.8).
    @discardableResult
    func step(timeoutMs: Int32) -> Bool {
        let counts = reader.screens.map { ($0.acceptedCount, $0.cursorAcceptedCount) }
        var uploaded = [Bool](repeating: false, count: presenters.count)
        var cursorUploaded = false
        let presentersNow = presenters
        let changed = reader.pump(
            timeoutMs: timeoutMs,
            copy: { screen, pixels, frame in
                guard screen < presentersNow.count else { return false }
                let succeeded = presentersNow[screen].upload(pixels: pixels, frame: frame)
                if succeeded && windowLifecycleSmoke {
                    lastFrameFingerprints[screen] = Self.fnv64(
                        UnsafeRawBufferPointer(start: pixels, count: frame.stride * frame.height))
                }
                uploaded[screen] = succeeded
                return succeeded
            },
            cursorCopy: { [presenter] pixels, cursor in
                cursorUploaded = true
                return presenter.uploadCursor(pixels: pixels, cursor: cursor)
            })
        for (screen, presenter) in presentersNow.enumerated() {
            guard screen < reader.screens.count else { break }
            let current = reader.screens[screen]
            // A screen announced during this pump had no counts before it (0 is the value before any frame).
            let acceptedBefore = screen < counts.count ? counts[screen].0 : 0
            if current.acceptedCount != acceptedBefore {
                presenter.commit(frameGeneration: current.lastFrame?.generation)
                if windowLifecycleSmoke, let frame = current.lastFrame {
                    fputs("WINDOW_LIFECYCLE|READER_ACCEPTED|screen=\(screen)|generation=\(frame.generation)|accepted_count=\(current.acceptedCount)|fnv64=\(String(format: "%016llx", lastFrameFingerprints[screen] ?? 0))\n", stderr)
                }
            } else if uploaded[screen] {
                presenter.discard()
            }
            if current.state != .showing { presenter.clear() }
            if reader.isTerminal || current.state.isTerminal { presenter.clear() }
        }
        // The cursor is independent of the frame: an accepted update commits the cursor state (and a new texture if the
        // shape changed); a discarded one drops only the staged texture. The reader state does not clear the cursor state
        // (10.6): the presenter draws it only over a shown frame.
        if let primary = reader.primary, primary.cursorAcceptedCount != (counts.first?.1 ?? 0) {
            presenter.commitCursor(primary.cursor)
        } else if cursorUploaded {
            presenter.discardCursor()
        }
        if reader.isTerminal { presenter.commitCursor(nil) }
        return changed
    }

    private let childLock = NSLock()
    private var childStatus: Int32?

    private static func decode(_ status: Int32) -> Int32 {
        if status & 0x7F != 0 { return 128 + (status & 0x7F) }
        return (status >> 8) & 0xFF
    }

    /// Waits up to `timeoutMs` for VMHost to end and caches its real status. Caller holds `childLock`.
    private func reapLocked(timeoutMs: Int) -> Int32? {
        if let childStatus { return childStatus }
        var waitedMs = 0
        while true {
            var status: Int32 = 0
            let waited = waitpid(pid, &status, WNOHANG)
            if waited == pid {
                childStatus = ViewerSession.decode(status)
                return childStatus
            }
            if waited < 0 && errno != EINTR {
                childStatus = 255 // the child is gone and its status is unavailable
                return childStatus
            }
            if waitedMs >= timeoutMs { return nil }
            usleep(10_000)
            waitedMs += 10
        }
    }

    /// Stops VMHost and reaps it; idempotent, returns its real outcome. The socket must already be closed:
    /// EOF is the normal stop signal (up to 2 s), then SIGTERM, up to 500 ms, then SIGKILL (section 2, item 4).
    @discardableResult
    func stopChild() -> Int32 {
        childLock.lock()
        defer { childLock.unlock() }
        if let status = reapLocked(timeoutMs: 2000) { return status }
        _ = kill(pid, SIGTERM)
        if let status = reapLocked(timeoutMs: 500) { return status }
        _ = kill(pid, SIGKILL)
        var status: Int32 = 0
        while true {
            let waited = waitpid(pid, &status, 0)
            if waited == pid { childStatus = ViewerSession.decode(status); break }
            if waited < 0 && errno == EINTR { continue }
            childStatus = 255
            break
        }
        return childStatus ?? 255
    }

    var childIsRunning: Bool {
        childLock.lock()
        defer { childLock.unlock() }
        return reapLocked(timeoutMs: 0) == nil
    }

    /// munmap + close the socket, then stop VMHost. Returns VMHost's exit status.
    func shutdown() -> Int32 {
        reader.teardown()
        benchmarkAck?.close()
        if let windowLifecycleTriggerFD { Darwin.close(windowLifecycleTriggerFD) }
        return stopChild()
    }

    @discardableResult
    func signalAuxiliaryWindowClosed() -> UInt64? {
        guard windowLifecycleSmoke, let windowLifecycleTriggerFD else { return nil }
        var byte: UInt8 = 1
        let sendStartedNs = DispatchTime.now().uptimeNanoseconds
        let written = Darwin.send(windowLifecycleTriggerFD, &byte, 1, 0)
        guard written == 1 else { return nil }
        return sendStartedNs
    }

    /// Pumps until the connection is announced (or failed), before any window exists (S10-15).
    func waitForAnnounce(timeoutMs: UInt64) {
        let deadline = DispatchTime.now().uptimeNanoseconds + timeoutMs * 1_000_000
        while reader.connection == .connecting {
            if DispatchTime.now().uptimeNanoseconds >= deadline { break }
            step(timeoutMs: 20)
        }
    }
}

/// Benchmark-only ACK channel. The ACK is sent only from Metal's presented handler and is keyed by
/// the generation actually committed to the drawable, never by the latest reader state.
private final class BenchmarkPresentationAck {
    private let fd: Int32
    private let lock = NSLock()
    private var closed = false
    private var count = 0

    init(fd: Int32) {
        self.fd = fd
        var noPipe: Int32 = 1
        _ = setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &noPipe, socklen_t(MemoryLayout<Int32>.size))
    }

    var acknowledgementCount: Int {
        lock.lock()
        defer { lock.unlock() }
        return count
    }

    func send(generation: UInt64, presentedMachNs: UInt64) {
        var bytes = [UInt8](repeating: 0, count: 16)
        for i in 0..<8 {
            bytes[i] = UInt8(truncatingIfNeeded: generation >> UInt64(i * 8))
            bytes[8 + i] = UInt8(truncatingIfNeeded: presentedMachNs >> UInt64(i * 8))
        }
        lock.lock()
        defer { lock.unlock() }
        guard !closed else { return }
        var sent = 0
        while sent < bytes.count {
            let result = bytes.withUnsafeBytes { raw in
                Darwin.send(fd, raw.baseAddress!.advanced(by: sent), raw.count - sent, 0)
            }
            if result > 0 { sent += result }
            else if result < 0 && errno == EINTR { continue }
            else { return }
        }
        count += 1
    }

    func close() {
        lock.lock()
        guard !closed else { lock.unlock(); return }
        closed = true
        lock.unlock()
        Darwin.close(fd)
    }
}

private func describe(_ state: FrameReaderState) -> String {
    switch state {
    case let .disconnected(reason), let .incompatible(reason): return "\(state.name): \(reason)"
    default: return state.name
    }
}

// MARK: Offscreen

/// Test-only image of `--dump-cursor-test`: 4x4 `BGRA8888_PREMUL`, pixel (i, j) = column i, row j. If (i + j) % 4 == 0 it is
/// transparent (0, 0, 0, 0); otherwise B = 40 + 50 i, G = 40 + 50 j, R = 255 - 40 (i + j), A = 255. Only A in {0, 255}.
/// With `translucent` (T = 1) the image has 0 < A < 255 everywhere: A = 64 * (1 + (i + j) % 3), B = A (i + 1) / 4,
/// G = A (j + 1) / 4, R = A ((i + j) % 4 + 1) / 4 (integer division; every colour channel <= A, premultiplied).
private func testCursorImage(translucent: Bool = false) -> [UInt8] {
    var bytes = [UInt8]()
    for j in 0..<4 {
        for i in 0..<4 {
            if translucent {
                let a = 64 * (1 + (i + j) % 3)
                bytes += [UInt8(a * (i + 1) / 4), UInt8(a * (j + 1) / 4), UInt8(a * ((i + j) % 4 + 1) / 4), UInt8(a)]
            } else if (i + j) % 4 == 0 {
                bytes += [0, 0, 0, 0]
            } else {
                bytes += [UInt8(40 + 50 * i), UInt8(40 + 50 * j), UInt8(255 - 40 * (i + j)), 255]
            }
        }
    }
    return bytes
}

/// Injects the synthetic accepted cursor through the presenter's real upload/commit path (no transport, no device).
private func injectTestCursor(
    _ test: (x: Int, y: Int, hotX: Int, hotY: Int, enabled: Bool, translucent: Bool), into presenter: MetalPresenter
) {
    let cursor = AcceptedCursor(
        cursorSeq: 1, enabled: test.enabled, shapeSeq: 1, width: 4, height: 4, hotX: test.hotX, hotY: test.hotY,
        posX: test.x, posY: test.y)
    _ = testCursorImage(translucent: test.translucent).withUnsafeBytes { presenter.uploadCursor(pixels: $0.baseAddress!, cursor: cursor) }
    presenter.commitCursor(cursor)
}

private func describe(_ placement: CursorPlacement?) -> String {
    guard let p = placement else { return "none" }
    return "rect=\(p.x0),\(p.y0),\(p.x1),\(p.y1) uv=\(p.u0),\(p.v0),\(p.du),\(p.dv)"
}

private func runOffscreen(config: ViewerConfig, dumpPath: String) throws {
    let target = config.dumpScreen
    let session = try ViewerSession(config: config, presenter: try MetalPresenter())
    let presenter = session.presenters[target]
    // The state of the dumped screen; the connection state while no ANNOUNCE of it has arrived.
    func targetState() -> FrameReaderState {
        session.reader.windowState(screen: target)
    }
    let deadline = DispatchTime.now().uptimeNanoseconds + config.timeoutMs * 1_000_000
    while targetState() != .showing && !targetState().isTerminal {
        if DispatchTime.now().uptimeNanoseconds >= deadline { break }
        session.step(timeoutMs: 50)
    }
    let finalState = targetState()
    var rendered: (width: Int, height: Int, pixels: [UInt8], viewport: Viewport, cursor: CursorPlacement?)?
    var logical = (width: 0, height: 0)
    if finalState == .showing, let frame = presenter.shownSize {
        logical = config.dumpLogicalSize ?? (frame.width, frame.height)
        let physical = ViewportLayout.drawableSize(
            logicalWidth: Double(logical.width), logicalHeight: Double(logical.height), scale: config.backingScale)
        // 16384 is the Metal 2D texture limit used by the option checks; a scaled size above it is a usage error.
        guard physical.width <= 16384, physical.height <= 16384 else {
            _ = session.shutdown()
            throw ViewerError.usage("drawable \(physical.width)x\(physical.height) exceeds 16384")
        }
        if let test = config.cursorTest {
            let generationBefore = session.reader.screens[target].lastFrame?.generation
            injectTestCursor(test, into: presenter)
            let generationAfter = session.reader.screens[target].lastFrame?.generation
            guard generationBefore == generationAfter else {
                _ = session.shutdown()
                throw ViewerError.state("cursor overlay changed frame generation \(generationBefore ?? 0) -> \(generationAfter ?? 0)")
            }
        }
        rendered = presenter.renderOffscreen(targetWidth: physical.width, targetHeight: physical.height, mode: config.mode)
    }
    let frameSize = presenter.shownSize
    let generation = (session.reader.screens.count > target ? session.reader.screens[target].lastFrame : nil)?.generation ?? 0
#if OD_GRAPHICS_LAB
    let accepted = session.reader.screens.count > target ? session.reader.screens[target].lastFrame : nil
#endif
    let status = session.shutdown()
    guard finalState == .showing else {
        throw ViewerError.state("no frame before the end: \(describe(finalState)) (VMHost exit status \(status))")
    }
    guard let rendered, let frameSize else { throw ViewerError.metal("offscreen render failed") }
#if OD_GRAPHICS_LAB
    if let scene = config.graphicsScene {
        let expectedGeneration: UInt64 = config.isDDIProfile ? 2 : 1
        guard frameSize.width == 800, frameSize.height == 600, rendered.width == 800,
              rendered.height == 600, generation == expectedGeneration, let accepted,
              accepted.modeChangeCount > 0, (scene < 3 || accepted.modeChangeCount == 1), status == 0 else {
            throw ViewerError.state("graphics-lab frame or VMHost status mismatch (VMHost exit status \(status))")
        }
        guard FileManager.default.createFile(atPath: dumpPath, contents: Data(rendered.pixels)) else {
            throw ViewerError.io("cannot write \(dumpPath)")
        }
        fputs("OD_GRAPHICS_VIEWER scene=\(scene) generation=\(generation) mode_change_count=\(accepted.modeChangeCount) vmhost_status=\(status)\n", stderr)
        return
    }
#endif
    guard FileManager.default.createFile(atPath: dumpPath, contents: Data(rendered.pixels)) else {
        throw ViewerError.io("cannot write \(dumpPath)")
    }
    guard status == 0 else { throw ViewerError.vmhost("exit status \(status) after EOF") }
    // width/height are the guest frame; logical (points) and physical (pixels) are the window and drawable sizes.
    print("dump-frame ok: state=SHOWING width=\(frameSize.width) height=\(frameSize.height) "
        + "bytes=\(rendered.pixels.count) generation=\(generation) mode=\(config.pixelExact ? "pixel-exact" : "fit") "
        + "logical=\(logical.width)x\(logical.height) physical=\(rendered.width)x\(rendered.height) "
        + "scale=\(config.backingScale) viewport=\(rendered.viewport) "
        + "visible=\(rendered.viewport.clipped(targetWidth: rendered.width, targetHeight: rendered.height)) "
        + "cursor=\(describe(rendered.cursor)) path=\(dumpPath)")
}

/// S10-15 profile-4 smoke: both screens must be SHOWING before either output is written.
private func normalizedOutputPath(_ path: String) -> String {
    let isAbsolute = path.hasPrefix("/")
    let basePath = isAbsolute ? "/" : URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
        .resolvingSymlinksInPath().standardizedFileURL.path
    var resolved = basePath.split(separator: "/").map(String.init)
    var unresolved: [String] = []

    // Resolve existing prefixes as each component is consumed. Lexically collapsing `..` first is incorrect when
    // the preceding component is a symlink (for example, `link/../out` uses the link target's parent).
    for component in path.split(separator: "/", omittingEmptySubsequences: true).map(String.init) {
        if component == "." { continue }
        if component == ".." {
            if !unresolved.isEmpty { unresolved.removeLast() }
            else if !resolved.isEmpty { resolved.removeLast() }
            continue
        }
        if !unresolved.isEmpty {
            unresolved.append(component)
            continue
        }
        let candidate = "/" + (resolved + [component]).joined(separator: "/")
        if FileManager.default.fileExists(atPath: candidate) {
            let canonical = URL(fileURLWithPath: candidate).resolvingSymlinksInPath().standardizedFileURL.path
            resolved = canonical.split(separator: "/").map(String.init)
        } else {
            unresolved.append(component)
        }
    }
    return "/" + (resolved + unresolved).joined(separator: "/")
}

private func fileIdentity(_ path: String) -> (volume: NSNumber, file: NSNumber)? {
    guard let attributes = try? FileManager.default.attributesOfItem(atPath: path),
          let volume = attributes[.systemNumber] as? NSNumber,
          let file = attributes[.systemFileNumber] as? NSNumber else { return nil }
    return (volume, file)
}

private func existingAncestor(of path: String) -> URL {
    var url = URL(fileURLWithPath: path).deletingLastPathComponent()
    while !FileManager.default.fileExists(atPath: url.path), url.path != "/" {
        url = url.deletingLastPathComponent()
    }
    return url
}

private func volumeProperties(for path: String) -> (caseSensitive: Bool?, uuid: String?, ancestor: URL) {
    let ancestor = existingAncestor(of: path)
    let values = try? ancestor.resourceValues(forKeys: [.volumeSupportsCaseSensitiveNamesKey, .volumeUUIDStringKey])
    return (values?.volumeSupportsCaseSensitiveNames, values?.volumeUUIDString, ancestor)
}

private func outputPathsAlias(_ first: String, _ second: String) -> Bool {
    let firstPath = normalizedOutputPath(first)
    let secondPath = normalizedOutputPath(second)
    if firstPath == secondPath { return true }

    // Existing hard links have different paths but share the same filesystem and file numbers.
    if let firstIdentity = fileIdentity(firstPath), let secondIdentity = fileIdentity(secondPath),
       firstIdentity.volume == secondIdentity.volume && firstIdentity.file == secondIdentity.file { return true }

    // Non-existing output files on a case-insensitive volume can still alias. Query volume properties from an
    // existing ancestor, then compare case-folded paths only when both destinations are on the same volume.
    let firstVolume = volumeProperties(for: firstPath)
    let secondVolume = volumeProperties(for: secondPath)
    let sameVolume: Bool
    if let firstUUID = firstVolume.uuid, let secondUUID = secondVolume.uuid {
        sameVolume = firstUUID == secondUUID
    } else if let firstParent = fileIdentity(firstVolume.ancestor.path),
              let secondParent = fileIdentity(secondVolume.ancestor.path) {
        sameVolume = firstParent.volume == secondParent.volume && firstParent.file == secondParent.file
    } else {
        sameVolume = firstVolume.ancestor.path == secondVolume.ancestor.path
    }
    return sameVolume && (firstVolume.caseSensitive == false || secondVolume.caseSensitive == false)
        && firstPath.compare(secondPath, options: [.caseInsensitive]) == .orderedSame
}

private func runPairedOffscreen(config: ViewerConfig, screen0Path: String, screen1Path: String) throws {
    let session = try ViewerSession(config: config, presenter: try MetalPresenter())
    func states() -> [FrameReaderState] {
        [session.reader.windowState(screen: 0), session.reader.windowState(screen: 1)]
    }
    let deadline = DispatchTime.now().uptimeNanoseconds + config.timeoutMs * 1_000_000
    while states().contains(where: { $0 != .showing && !$0.isTerminal }) {
        if states().contains(.disabled) { break }
        if DispatchTime.now().uptimeNanoseconds >= deadline { break }
        session.step(timeoutMs: 50)
    }
    let finalStates = states()
    guard finalStates == [.showing, .showing] else {
        let status = session.shutdown()
        throw ViewerError.state("paired dump requires both screens SHOWING; screen0=\(describe(finalStates[0])) "
            + "screen1=\(describe(finalStates[1])) (VMHost exit status \(status))")
    }

    var outputs: [(path: String, frame: AcceptedFrame, pixels: [UInt8], generation: UInt64)] = []
    for screen in 0..<2 {
        let presenter = session.presenters[screen]
        guard let frame = session.reader.screens[screen].lastFrame,
              let rendered = presenter.renderOffscreen(targetWidth: frame.width, targetHeight: frame.height, mode: config.mode) else {
            _ = session.shutdown()
            throw ViewerError.metal("offscreen render failed for screen \(screen)")
        }
        outputs.append((screen == 0 ? screen0Path : screen1Path, frame, rendered.pixels,
            session.reader.screens[screen].lastFrame?.generation ?? 0))
    }
    let status = session.shutdown()
    guard status == 0 else { throw ViewerError.vmhost("exit status \(status) after EOF") }
    for output in outputs {
        guard FileManager.default.createFile(atPath: output.path, contents: Data(output.pixels)) else {
            throw ViewerError.io("cannot write \(output.path)")
        }
    }
    for (screen, output) in outputs.enumerated() {
        print("dump-frame ok: screen=\(screen) state=SHOWING width=\(output.frame.width) height=\(output.frame.height) "
            + "bytes=\(output.pixels.count) generation=\(output.generation) path=\(output.path)")
    }
}

// MARK: Watch (S10-24)

private func runWatch(config: ViewerConfig, watchMs: UInt64) throws {
    let session = try ViewerSession(config: config, presenter: try MetalPresenter())
    let deadline = DispatchTime.now().uptimeNanoseconds + watchMs * 1_000_000
    var lastLine = ""
    func report() {
        let state = session.reader.windowState(screen: 0)
        var line = "viewer-state: \(describe(state))"
        if state == .showing, let frame = session.reader.lastFrame {
            line += " width=\(frame.width) height=\(frame.height) mode_change_count=\(frame.modeChangeCount)"
        }
        if line != lastLine {
            print(line)
            fflush(stdout)
            lastLine = line
        }
    }
    report()
    while DispatchTime.now().uptimeNanoseconds < deadline {
        session.step(timeoutMs: 20)
        report()
        if session.reader.isTerminal { break }
    }
    let state = session.reader.windowState(screen: 0)
    let frame = session.reader.lastFrame
    let accepted = session.reader.acceptedCount
    let status = session.shutdown()
    print("viewer-end: state=\(state.name) generation=\(frame?.generation ?? 0) accepted=\(accepted) vmhost_status=\(status)")
    fflush(stdout)
}

// MARK: Window

private final class ViewerDelegate: NSObject, NSApplicationDelegate {
    private enum WindowLifecycleStage {
        case waitingForFrames
        case waitingAfterAuxiliaryClose
        case closingPrimary
        case finished
    }

    private let config: ViewerConfig
    private var session: ViewerSession?
    /// One window per screen (S10-15); index 0 is the primary window whose closing ends the viewer (16.11).
    private var windows: [DisplayWindow] = []
    private let stopped = DispatchSemaphore(value: 0)
    private let stopLock = NSLock()
    private var stopFlag = false
    private var exitStatus: Int32 = 0
    private var readerStarted = false
    private var lifecycleStage: WindowLifecycleStage = .waitingForFrames
    private weak var lifecyclePrimaryDisplay: DisplayWindow?
    private weak var lifecyclePrimaryWindow: NSWindow?
    private weak var lifecycleAuxiliaryDisplay: DisplayWindow?
    private weak var lifecycleAuxiliaryWindow: NSWindow?
    private var lifecycleAuxiliaryWillClose = false
    private var lifecyclePrimaryWillClose = false
    private var lifecycleAuxiliaryVisibleAtPrimaryClose = false
    private var lifecyclePrimaryHiddenAfterClose = false
    private var lifecycleFollowupSnapshotLogged = false
    private var lifecycleInitialGenerations: [UInt64] = []
    private var lifecycleInitialAccepted: [Int] = []
    private var lifecycleInitialFingerprints: [UInt64] = []
    private var lifecycleAuxiliaryClosedAtNs: UInt64 = 0
    private var lifecycleAuxiliaryCloseEventNs: UInt64 = 0
    private var lifecycleCloseObservers: [Int: NSObjectProtocol] = [:]

    init(config: ViewerConfig) { self.config = config }

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let presenter = try MetalPresenter()
            let session = try ViewerSession(config: config, presenter: presenter)
            self.session = session
            if config.profile == "benchmark", let ack = session.benchmarkAck {
                presenter.benchmarkPresented = { generation, presentedNs, renderWallNs, renderCpuNs in
                    fputs("S10_BENCH|present|gen=\(generation)|present_mach_ns=\(presentedNs)|ui_render_wall_ns=\(renderWallNs)|ui_render_cpu_ns=\(renderCpuNs)\n", stderr)
                    ack.send(generation: generation, presentedMachNs: presentedNs)
                }
                let displayID = CGMainDisplayID()
                let refreshHz = CGDisplayCopyDisplayMode(displayID)?.refreshRate ?? 0
                let displayMode = CGDisplayCopyDisplayMode(displayID)
                fputs("S10_BENCH|display|id=\(displayID)|pixel_width=\(displayMode?.pixelWidth ?? 0)|pixel_height=\(displayMode?.pixelHeight ?? 0)|refresh_hz=\(refreshHz)\n", stderr)
            }
            // The windows are created after the ANNOUNCE of every screen, on the main thread, before the reader thread.
            session.waitForAnnounce(timeoutMs: config.timeoutMs)
            if config.windowLifecycleSmoke {
                guard session.reader.connection == .noSignal,
                      session.reader.screens.count == config.screens,
                      session.reader.screens.allSatisfy(\.announced) else {
                    throw ViewerError.state("window lifecycle smoke did not receive ANNOUNCE for configured screens")
                }
                print("WINDOW_LIFECYCLE|ANNOUNCED|screens=\(session.reader.screens.indices.map { String($0) }.joined(separator: ","))")
            }
            let title = session.presenters.count == 2 ? "Open Desktop display viewer (screen 0)"
                : "Open Desktop display viewer (\(config.profile == "probe" ? "probe" : "test pattern"))"
            let benchmarkSize: NSSize
            if config.profile == "benchmark", let width = config.benchmarkWidth, let height = config.benchmarkHeight {
                let scale = NSScreen.main?.backingScaleFactor ?? 1
                benchmarkSize = NSSize(width: CGFloat(width) / scale, height: CGFloat(height) / scale)
            } else {
                benchmarkSize = NSSize(width: 640, height: 480)
            }
            let first = DisplayWindow(
                presenter: session.presenters[0], title: title,
                contentSize: benchmarkSize, mode: config.mode, input: session.input)
            if config.windowLifecycleSmoke {
                first.window.identifier = NSUserInterfaceItemIdentifier("org.opendesk.s10-15.window-lifecycle.screen0")
                lifecyclePrimaryDisplay = first
                lifecyclePrimaryWindow = first.window
                lifecycleCloseObservers[0] = NotificationCenter.default.addObserver(
                    forName: NSWindow.willCloseNotification, object: first.window, queue: .main
                ) { [weak self] notification in
                    self?.windowLifecycleWillClose(screen: 0, window: notification.object as? NSWindow)
                }
            }
            windows.append(first)
            first.show()
            if config.windowLifecycleSmoke {
                try logLifecycleWindow(first, screen: 0, phase: "CREATED_SHOWN")
            }
            if config.profile == "benchmark", let width = config.benchmarkWidth, let height = config.benchmarkHeight {
                let geometry = first.benchmarkGeometry
                fputs("S10_BENCH|window|guest_width=\(width)|guest_height=\(height)|logical_width=\(geometry.logicalWidth)|logical_height=\(geometry.logicalHeight)|drawable_width=\(geometry.physicalWidth)|drawable_height=\(geometry.physicalHeight)|scale=\(geometry.scale)\n", stderr)
            }
            if session.presenters.count == 2 {
                let second = DisplayWindow(
                    presenter: session.presenters[1], title: "Open Desktop display viewer (screen 1)",
                    contentSize: NSSize(width: 640, height: 480), mode: config.mode, input: nil)
                if config.windowLifecycleSmoke {
                    second.window.identifier = NSUserInterfaceItemIdentifier("org.opendesk.s10-15.window-lifecycle.screen1")
                    lifecycleAuxiliaryDisplay = second
                    lifecycleAuxiliaryWindow = second.window
                    lifecycleCloseObservers[1] = NotificationCenter.default.addObserver(
                        forName: NSWindow.willCloseNotification, object: second.window, queue: .main
                    ) { [weak self] notification in
                        self?.windowLifecycleWillClose(screen: 1, window: notification.object as? NSWindow)
                    }
                }
                windows.append(second)
                second.show()
                if config.windowLifecycleSmoke {
                    try logLifecycleWindow(second, screen: 1, phase: "CREATED_SHOWN")
                }
            }
            // Closing the screen-0 window ends the viewer and therefore VMHost (FRAME_TRANSPORT_V1.md, 11.8).
            if !config.windowLifecycleSmoke || config.windowLifecyclePrimaryFirst {
                NotificationCenter.default.addObserver(
                    forName: NSWindow.willCloseNotification, object: first.window, queue: .main
                ) { [weak self] _ in
                    if self?.config.windowLifecycleSmoke == true {
                        print("WINDOW_LIFECYCLE|PRIMARY_CLOSE_TERMINATE_OBSERVER|visible_auxiliary=\(self?.lifecycleAuxiliaryWindow?.isVisible ?? false)")
                        fflush(stdout)
                    }
                    // Defer out of the native willClose notification so a `.terminateLater` reply can be serviced by
                    // the main run loop while the auxiliary screen remains open.
                    DispatchQueue.main.async { NSApp.terminate(nil) }
                }
            }
            session.input?.start()
            NSApp.activate(ignoringOtherApps: true)
            readerStarted = true
            Thread.detachNewThread { [weak self] in self?.readerLoop(session) }
            if config.windowLifecycleSmoke {
                DispatchQueue.main.asyncAfter(deadline: .now() + .seconds(20)) { [weak self] in
                    guard let self, self.lifecycleStage != .finished else { return }
                    self.failWindowLifecycle("timed out before primary-window teardown")
                }
            }
            if let delay = config.closeAfterMs {
                DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(Int(delay))) { NSApp.terminate(nil) }
            }
        } catch {
            fputs("display-viewer: \(error)\n", stderr)
            _ = session?.shutdown()
            exit(1)
        }
    }

    /// Reader thread: owns the FrameReader until it ends, then reports each window's state to the main thread.
    private func readerLoop(_ session: ViewerSession) {
        var published: [FrameReaderState] = []
        var statusDetail: String?
        var publishedShown: ShownFrame?
        var publishedGeneration: UInt64?
        while !isStopRequested() {
            let changed = session.step(timeoutMs: 100)
            let connection = session.reader.connection
            if connection.isTerminal, statusDetail == nil {
                // section 7.2: munmap and close are done by the reader; stop and reap VMHost, keep its real status.
                if config.profile == "benchmark" {
                    fputs("S10_BENCH|reader_terminal|detail=\(describe(connection))\n", stderr)
                }
                let status = session.stopChild()
                statusDetail = "\(describe(connection)) (VMHost exit status \(status))"
                if config.profile == "benchmark" {
                    fputs("S10_BENCH|child_exit|status=\(status)|acks=\(session.benchmarkAck?.acknowledgementCount ?? 0)\n", stderr)
                }
                if config.profile == "benchmark" {
                    let expected = config.benchmarkSamples + 1
                    if status != 0 || session.benchmarkAck?.acknowledgementCount ?? 0 < expected {
                        setFailed()
                    }
                    DispatchQueue.main.async { NSApp.terminate(nil) }
                } else {
                    setFailed()
                }
            }
            // Each window shows its own screen (the connection state while connecting or after a failure, 11.7); the state
            // of screen 0 never stands in for another screen.
            let acceptedAtNs = DispatchTime.now().uptimeNanoseconds
            let states: [FrameReaderState] = session.presenters.indices.map { session.reader.windowState(screen: $0) }
            let generations = session.reader.screens.map { $0.lastFrame?.generation ?? 0 }
            let acceptedCounts = session.reader.screens.map(\.acceptedCount)
            let fingerprints = session.reader.screens.indices.map { session.lastFrameFingerprints[$0] ?? 0 }
            // S10-16: the shown frame for absolute mouse positions: only while SHOWING, with the mode count of that frame.
            var shown: ShownFrame?
            var shownGeneration: UInt64?
            if let primary = session.reader.primary, primary.state == .showing, let frame = primary.lastFrame {
                shown = ShownFrame(width: frame.width, height: frame.height, modeChangeCount: frame.modeChangeCount)
                shownGeneration = frame.generation
            }
            if changed || published != states || shown != publishedShown || shownGeneration != publishedGeneration {
                published = states
                publishedShown = shown
                publishedGeneration = shownGeneration
                let detail = statusDetail
                DispatchQueue.main.async { [weak self] in
                    guard let self else { return }
                    for (index, window) in self.windows.enumerated() where index < states.count {
                        window.update(state: states[index], detail: detail, shown: index == 0 ? shown : nil,
                                      benchmarkGeneration: index == 0 ? shownGeneration : nil)
                        if self.config.windowLifecycleSmoke { window.window.displayIfNeeded() }
                    }
                    if self.config.windowLifecycleSmoke {
                        self.advanceWindowLifecycleSmoke(session: session, states: states,
                                                         generations: generations, acceptedCounts: acceptedCounts,
                                                         fingerprints: fingerprints, acceptedAtNs: acceptedAtNs)
                    }
                }
            }
            if connection.isTerminal { break }
        }
        // The reader belongs to this thread; ownership returns to the main thread through the semaphore.
        stopped.signal()
    }

    private func logLifecycleWindow(_ display: DisplayWindow, screen: Int, phase: String) throws {
        let window = display.window
        let expectedIdentifier = "org.opendesk.s10-15.window-lifecycle.screen\(screen)"
        guard window.identifier?.rawValue == expectedIdentifier,
              window.windowNumber > 0, window.isVisible,
              NSApp.windows.contains(where: { $0 === window }) else {
            throw ViewerError.state("screen \(screen) NSWindow was not created and ordered visibly")
        }
        print("WINDOW_LIFECYCLE|\(phase)|screen=\(screen)|id=\(expectedIdentifier)|window_number=\(window.windowNumber)|visible=\(window.isVisible)|listed=true")
        fflush(stdout)
        fflush(stdout)
    }

    private func windowLifecycleWillClose(screen: Int, window: NSWindow?) {
        guard config.windowLifecycleSmoke, let window else { return }
        let identifier = window.identifier?.rawValue ?? "missing"
        print("WINDOW_LIFECYCLE|WILL_CLOSE|screen=\(screen)|id=\(identifier)|window_number=\(window.windowNumber)")
        fflush(stdout)
        if let observer = lifecycleCloseObservers.removeValue(forKey: screen) {
            NotificationCenter.default.removeObserver(observer)
        }
        if screen == 1 {
            guard identifier == "org.opendesk.s10-15.window-lifecycle.screen1" else {
                failWindowLifecycle("unexpected NSWindow closed for auxiliary screen")
                return
            }
            lifecycleAuxiliaryWillClose = true
            let closeEventNs = DispatchTime.now().uptimeNanoseconds
            lifecycleAuxiliaryCloseEventNs = closeEventNs
            if config.profile == "pattern" {
                guard let triggerSentNs = session?.signalAuxiliaryWindowClosed() else {
                    failWindowLifecycle("could not send auxiliary close acknowledgement to VMHost")
                    return
                }
                print("WINDOW_LIFECYCLE|AUX_CLOSE_ACK|close_event_ns=\(closeEventNs)|trigger_send_started_ns=\(triggerSentNs)")
            }
        } else {
            guard identifier == "org.opendesk.s10-15.window-lifecycle.screen0",
                  lifecycleStage == .closingPrimary else {
                failWindowLifecycle("primary NSWindow closed before lifecycle assertions completed")
                return
            }
            lifecyclePrimaryWillClose = true
            if config.windowLifecyclePrimaryFirst {
                lifecycleAuxiliaryVisibleAtPrimaryClose = lifecycleAuxiliaryWindow?.isVisible == true
                    && NSApp.windows.contains(where: { $0 === lifecycleAuxiliaryWindow })
                print("WINDOW_LIFECYCLE|AUX_VISIBLE_AT_PRIMARY_CLOSE|visible=\(lifecycleAuxiliaryVisibleAtPrimaryClose)")
                fflush(stdout)
                if !lifecycleAuxiliaryVisibleAtPrimaryClose {
                    failWindowLifecycle("auxiliary window was not visible when primary closed")
                }
            }
        }
    }

    private func advanceWindowLifecycleSmoke(session: ViewerSession, states: [FrameReaderState],
                                               generations: [UInt64], acceptedCounts: [Int], fingerprints: [UInt64],
                                               acceptedAtNs: UInt64) {
        guard config.windowLifecycleSmoke else { return }
        switch lifecycleStage {
        case .waitingForFrames:
            if config.screens == 1 {
                guard states.count == 1, generations.count == 1, acceptedCounts.count == 1,
                      fingerprints.count == 1, fingerprints[0] != 0,
                      states[0] == .showing, generations[0] > 0,
                      windows.count == 1, let primary = windows.first,
                      primary.window.isVisible,
                      NSApp.windows.contains(where: { $0 === primary.window }) else { return }
                let screen1Windows = NSApp.windows.filter {
                    $0.identifier?.rawValue == "org.opendesk.s10-15.window-lifecycle.screen1"
                }
                let visibleWindows = NSApp.windows.filter(\.isVisible)
                guard screen1Windows.isEmpty, visibleWindows.count == 1, visibleWindows[0] === primary.window else {
                    failWindowLifecycle("single-screen profile did not leave exactly its screen-0 window visible")
                    return
                }
                lifecycleInitialGenerations = generations
                lifecycleInitialAccepted = acceptedCounts
                lifecycleInitialFingerprints = fingerprints
                print("WINDOW_LIFECYCLE|SINGLE_SCREEN_ONLY|windows=1|visible_windows=1|screen0_generation=\(generations[0])|screen0_fnv64=\(String(format: "%016llx", fingerprints[0]))|screen1_windows=0")
                fflush(stdout)
                lifecycleStage = .closingPrimary
                primary.window.close()
                return
            }
            guard states.count == 2, generations.count == 2, acceptedCounts.count == 2,
                  fingerprints.count == 2, fingerprints[0] != 0, fingerprints[1] != 0,
                  states[0] == .showing, states[1] == .showing,
                  generations[0] > 0, generations[1] > 0,
                  windows.count == 2 else { return }
            lifecycleInitialGenerations = generations
            lifecycleInitialAccepted = acceptedCounts
            lifecycleInitialFingerprints = fingerprints
            print("WINDOW_LIFECYCLE|SHOWING|screen0_generation=\(generations[0])|screen1_generation=\(generations[1])|screen0_accepted=\(acceptedCounts[0])|screen1_accepted=\(acceptedCounts[1])|screen0_fnv64=\(String(format: "%016llx", fingerprints[0]))|screen1_fnv64=\(String(format: "%016llx", fingerprints[1]))")
            if config.windowLifecyclePrimaryFirst {
                guard windows.count == 2, windows[1].window.isVisible,
                      NSApp.windows.contains(where: { $0 === windows[1].window }) else {
                    failWindowLifecycle("auxiliary window was not visible before primary close")
                    return
                }
                lifecycleAuxiliaryDisplay = windows[1]
                lifecycleAuxiliaryWindow = windows[1].window
                print("WINDOW_LIFECYCLE|AUX_VISIBLE_BEFORE_PRIMARY_CLOSE|visible=true|listed=true")
                lifecycleStage = .closingPrimary
                windows[0].window.close()
                fflush(stdout)
                return
            }
            let auxiliary = windows[1]
            lifecycleAuxiliaryDisplay = auxiliary
            lifecycleAuxiliaryWindow = auxiliary.window
            lifecycleAuxiliaryClosedAtNs = DispatchTime.now().uptimeNanoseconds
            auxiliary.window.close()
            windows.remove(at: 1)
            if config.profile == "probe" {
                lifecycleStage = .closingPrimary
                closeProbePrimaryAfterAuxiliaryClose()
                return
            }
            lifecycleStage = .waitingAfterAuxiliaryClose
        case .waitingAfterAuxiliaryClose:
            guard lifecycleAuxiliaryWillClose else { return }
            if !lifecycleFollowupSnapshotLogged, (generations.first ?? 0) > (lifecycleInitialGenerations.first ?? 0) {
                lifecycleFollowupSnapshotLogged = true
                print("WINDOW_LIFECYCLE|FOLLOWUP_SNAPSHOT|accepted_ns=\(acceptedAtNs)|close_event_ns=\(lifecycleAuxiliaryCloseEventNs)|state=\(states.first?.name ?? "missing")|generation=\(generations.first ?? 0)|fingerprint=\(String(format: "%016llx", fingerprints.first ?? 0))|initial_generation=\(lifecycleInitialGenerations.first ?? 0)|initial_fingerprint=\(String(format: "%016llx", lifecycleInitialFingerprints.first ?? 0))|screens=\(generations.count)|windows=\(windows.count)")
                fflush(stdout)
            }
            guard generations.count == 2, acceptedCounts.count == 2,
                  states.first == .showing, generations[0] > lifecycleInitialGenerations[0],
                  acceptedAtNs > lifecycleAuxiliaryCloseEventNs else { return }
            guard fingerprints.count == 2, fingerprints[0] != lifecycleInitialFingerprints[0] else {
                failWindowLifecycle("screen 0 follow-up frame reused the prior pixel bytes")
                return
            }
            guard session.childIsRunning else {
                failWindowLifecycle("VMHost exited after auxiliary window close")
                return
            }
            guard windows.count == 1, let primary = windows.first,
                  primary.window.isVisible,
                  NSApp.windows.contains(where: { $0 === primary.window }) else {
                failWindowLifecycle("primary window or shared reader did not remain live")
                return
            }
            let auxiliaryID = "org.opendesk.s10-15.window-lifecycle.screen1"
            let auxiliaryWindows = NSApp.windows.filter { $0.identifier?.rawValue == auxiliaryID }
            let auxiliaryStillListed = !auxiliaryWindows.isEmpty
            let auxiliaryVisible = auxiliaryWindows.contains { $0.isVisible }
            let auxiliaryWrapperReleased = lifecycleAuxiliaryDisplay == nil
            // Under ARC, DisplayWindow intentionally uses `isReleasedWhenClosed = false`: AppKit may therefore
            // list a closed, hidden NSWindow. The product-owned wrapper must still be gone, and the auxiliary
            // window must be invisible before the shared reader continues.
            if auxiliaryVisible || !auxiliaryWrapperReleased {
                let elapsed = DispatchTime.now().uptimeNanoseconds &- lifecycleAuxiliaryClosedAtNs
                if elapsed > 2_000_000_000 {
                    failWindowLifecycle("closed auxiliary window remained visible or its wrapper stayed retained")
                } else {
                    // Profile 4 has no further frames after the one lifecycle stimulus, so recheck AppKit release on a
                    // bounded main-queue timer instead of waiting for another reader callback that may never arrive.
                    DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(50)) { [weak self] in
                        self?.advanceWindowLifecycleSmoke(session: session, states: states, generations: generations,
                                                          acceptedCounts: acceptedCounts, fingerprints: fingerprints,
                                                          acceptedAtNs: acceptedAtNs)
                    }
                }
                return
            }
            print("WINDOW_LIFECYCLE|AUX_DESTROYED_AND_READER_CONTINUED|accepted_ns=\(acceptedAtNs)|close_event_ns=\(lifecycleAuxiliaryCloseEventNs)|screen0_generation=\(generations[0])|screen0_initial_fnv64=\(String(format: "%016llx", lifecycleInitialFingerprints[0]))|screen0_fnv64=\(String(format: "%016llx", fingerprints[0]))|screen1_accepted=\(acceptedCounts[1])|vmhost_alive=true|primary_visible=true|aux_listed=\(auxiliaryStillListed)|aux_visible=\(auxiliaryVisible)|aux_wrapper_released=\(auxiliaryWrapperReleased)")
            lifecycleStage = .closingPrimary
            primary.window.close()
        case .closingPrimary, .finished:
            break
        }
        fflush(stdout)
    }

    private func closeProbePrimaryAfterAuxiliaryClose() {
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self] in
            guard let self, self.lifecycleStage == .closingPrimary, let primary = self.windows.first else { return }
            guard self.lifecycleAuxiliaryWillClose else {
                let elapsed = DispatchTime.now().uptimeNanoseconds &- self.lifecycleAuxiliaryClosedAtNs
                if elapsed < 2_000_000_000 {
                    self.closeProbePrimaryAfterAuxiliaryClose()
                } else {
                    self.failWindowLifecycle("guest-probe auxiliary window closed without WILL_CLOSE")
                }
                return
            }
            let auxiliaryID = "org.opendesk.s10-15.window-lifecycle.screen1"
            let auxiliaryWindows = NSApp.windows.filter { $0.identifier?.rawValue == auxiliaryID }
            let auxiliaryListed = !auxiliaryWindows.isEmpty
            let auxiliaryVisible = auxiliaryWindows.contains { $0.isVisible }
            let auxiliaryWrapperReleased = self.lifecycleAuxiliaryDisplay == nil
            if auxiliaryVisible || !auxiliaryWrapperReleased {
                let elapsed = DispatchTime.now().uptimeNanoseconds &- self.lifecycleAuxiliaryClosedAtNs
                if elapsed < 2_000_000_000 {
                    self.closeProbePrimaryAfterAuxiliaryClose()
                } else {
                    self.failWindowLifecycle("guest-probe auxiliary window remained visible or its wrapper stayed retained")
                }
                return
            }
            guard self.session?.childIsRunning == true, primary.window.isVisible,
                  self.readerStarted else {
                self.failWindowLifecycle("reader, VMHost, or primary window did not remain live after auxiliary close")
                return
            }
            print("WINDOW_LIFECYCLE|PROBE_AUX_CLOSED_READER_LIVE|aux_listed=\(auxiliaryListed)|aux_visible=\(auxiliaryVisible)|aux_wrapper_released=\(auxiliaryWrapperReleased)|primary_visible=true|vmhost_alive=true|reader_started=true")
            primary.window.close()
        }
    }

    private func failWindowLifecycle(_ reason: String) {
        guard config.windowLifecycleSmoke, lifecycleStage != .finished else { return }
        fputs("WINDOW_LIFECYCLE|FAIL|\(reason)\n", stderr)
        fflush(stderr)
        setFailed()
        lifecycleStage = .finished
        if let primary = windows.first { primary.window.close() }
        NSApp.terminate(nil)
    }

    private func setFailed() {
        stopLock.lock()
        exitStatus = 1
        stopLock.unlock()
    }

    private func isStopRequested() -> Bool {
        stopLock.lock()
        defer { stopLock.unlock() }
        return stopFlag
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        if config.windowLifecycleSmoke {
            print("WINDOW_LIFECYCLE|LAST_WINDOW_TERMINATION_DECISION|return=true")
            fflush(stdout)
        }
        return true
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if config.windowLifecycleSmoke {
            print("WINDOW_LIFECYCLE|APPLICATION_SHOULD_TERMINATE|primary_will_close=\(lifecyclePrimaryWillClose)")
            fflush(stdout)
        }
        guard config.windowLifecycleSmoke, lifecyclePrimaryWillClose else { return .terminateNow }
        if config.windowLifecyclePrimaryFirst {
            let visible = lifecyclePrimaryWindow?.isVisible ?? true
            lifecyclePrimaryHiddenAfterClose = !visible
            print("WINDOW_LIFECYCLE|PRIMARY_CLOSE_SETTLED|visible=\(visible)")
            fflush(stdout)
            return visible ? .terminateCancel : .terminateNow
        }
        // Defer only the final termination reply so AppKit can finish hiding the closed NSWindow. The actual request still
        // comes through applicationShouldTerminateAfterLastWindowClosed returning true.
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(100)) { [weak self] in
            guard let self else {
                sender.reply(toApplicationShouldTerminate: false)
                return
            }
            let visible = NSApp.windows.contains {
                $0.identifier?.rawValue == "org.opendesk.s10-15.window-lifecycle.screen0" && $0.isVisible
            }
            self.lifecyclePrimaryHiddenAfterClose = !visible
            print("WINDOW_LIFECYCLE|PRIMARY_CLOSE_SETTLED|visible=\(visible)")
            fflush(stdout)
            sender.reply(toApplicationShouldTerminate: !visible)
        }
        return .terminateLater
    }

    func applicationWillTerminate(_ notification: Notification) {
        if config.windowLifecycleSmoke {
            print("WINDOW_LIFECYCLE|APPLICATION_WILL_TERMINATE")
            fflush(stdout)
        }
        stopLock.lock()
        stopFlag = true
        stopLock.unlock()
        let readerStopped = !readerStarted || stopped.wait(timeout: .now() + 8) == .success
        if config.windowLifecycleSmoke && (!readerStopped || !lifecyclePrimaryWillClose
            || !lifecyclePrimaryHiddenAfterClose || lifecycleStage != .closingPrimary
            || (config.windowLifecyclePrimaryFirst && !lifecycleAuxiliaryVisibleAtPrimaryClose)) {
            fputs("WINDOW_LIFECYCLE|FAIL|primary close or reader termination did not complete cleanly\n", stderr)
            setFailed()
        }
        if config.windowLifecycleSmoke {
            if let geometry = windows.first?.geometryDescription { print("window geometry: \(geometry)") }
            if let text = windows.first?.inputStatusText { print("input channel: \(text)") }
            windows.first?.tearDownInput() // closes the input channel: VMHost sees EOF on it
        } else if let window = windows.first {
            print("window geometry: \(window.geometryDescription)")
            if let text = window.inputStatusText { print("input channel: \(text)") }
            window.tearDownInput()
        }
        session?.benchmarkAck?.close()
        let vmhostStatus = session?.shutdown()
        if let status = vmhostStatus, status != 0 {
            fputs("display-viewer: VMHost exit status \(status)\n", stderr)
            setFailed()
        }
        if config.windowLifecycleSmoke {
            let knownIdentifiers: Set<String> = [
                "org.opendesk.s10-15.window-lifecycle.screen0", "org.opendesk.s10-15.window-lifecycle.screen1",
            ]
            // Drop the delegate's last strong references before asking AppKit whether the closed windows remain.
            windows.removeAll()
            let retainedClosedWindows = NSApp.windows.filter { window in
                guard let identifier = window.identifier?.rawValue else { return false }
                return knownIdentifiers.contains(identifier)
            }
            let visibleClosedWindows = retainedClosedWindows.filter { window in
                if config.windowLifecyclePrimaryFirst,
                   window.identifier?.rawValue == "org.opendesk.s10-15.window-lifecycle.screen1" {
                    return false // screen 1 deliberately remains open while primary teardown is exercised
                }
                return window.isVisible
            }.count
            let wrappersReleased = lifecyclePrimaryDisplay == nil && lifecycleAuxiliaryDisplay == nil
            if visibleClosedWindows != 0 || !wrappersReleased || vmhostStatus != 0 {
                fputs("WINDOW_LIFECYCLE|FAIL|closed window visibility, wrapper release, or VMHost exit check failed\n", stderr)
                setFailed()
            }
            for observer in lifecycleCloseObservers.values { NotificationCenter.default.removeObserver(observer) }
            lifecycleCloseObservers.removeAll()
            stopLock.lock()
            let lifecycleStatus = exitStatus
            stopLock.unlock()
            print("WINDOW_LIFECYCLE|TEARDOWN|reader_stopped=\(readerStopped)|screen0_will_close=\(lifecyclePrimaryWillClose)|vmhost_exit=\(vmhostStatus ?? 255)|visible_closed_windows=\(visibleClosedWindows)|aux_visible_at_primary_close=\(lifecycleAuxiliaryVisibleAtPrimaryClose)|appkit_retained_closed_windows=\(retainedClosedWindows.count)|display_wrappers_released=\(wrappersReleased)|exit=\(lifecycleStatus)")
            fflush(stdout)
            lifecycleStage = .finished
        }
        stopLock.lock()
        let code = exitStatus
        stopLock.unlock()
        exit(code)
    }
}

#if OD_GRAPHICS_LAB
/// One-shot visible drawable smoke. It stops reading as soon as its first frame
/// is accepted, then presents and reads back that drawable without blocking the
/// AppKit run loop.
private final class GraphicsDrawableDelegate: NSObject, NSApplicationDelegate {
    private let config: ViewerConfig
    private let path: String
    private var session: ViewerSession?
    private var window: DisplayWindow?
    private var timer: Timer?
    private var deadline: UInt64 = 0
    private var finished = false
    private var firstFrameAccepted = false
    private var drawableAttempts: DrawableReadbackAttempts?
    private var acceptedFrame: AcceptedFrame?

    init(config: ViewerConfig, path: String) {
        self.config = config
        self.path = path
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let presenter = try MetalPresenter()
            let session = try ViewerSession(config: config, presenter: presenter)
            self.session = session
            let scale = NSScreen.main?.backingScaleFactor ?? 1
            let display = DisplayWindow(
                presenter: presenter,
                title: "Open Desktop graphics viewer",
                contentSize: NSSize(width: 800 / scale, height: 600 / scale),
                mode: .pixelExact,
                readableDrawable: true
            )
            self.window = display
            display.window.center()
            display.show()
            NotificationCenter.default.addObserver(
                self,
                selector: #selector(windowWillClose(_:)),
                name: NSWindow.willCloseNotification,
                object: display.window
            )
            let now = DispatchTime.now().uptimeNanoseconds
            let timeout = config.timeoutMs.multipliedReportingOverflow(by: 1_000_000)
            let deadlineAddition = now.addingReportingOverflow(timeout.partialValue)
            deadline = timeout.overflow || deadlineAddition.overflow ? UInt64.max : deadlineAddition.partialValue
            timer = Timer.scheduledTimer(withTimeInterval: 0.01, repeats: true) { [weak self] _ in
                self?.pumpFirstFrame()
            }
        } catch {
            finish(error: "\(error)")
        }
    }

    private func pumpFirstFrame() {
        guard !finished, let session else { return }
        if DispatchTime.now().uptimeNanoseconds >= deadline {
            if firstFrameAccepted, drawableAttempts?.hasStarted != true, let window {
                finish(error: "timed out waiting for a visible active window before drawable acquisition " +
                       "(visible=\(window.window.isVisible) occlusion_visible=\(window.window.occlusionState.contains(.visible)) " +
                       "miniaturized=\(window.window.isMiniaturized) active_space=\(window.window.isOnActiveSpace) " +
                       "app_active=\(NSApp.isActive))")
            } else if drawableAttempts?.hasStarted == true {
                finish(error: "timed out waiting for drawable callbacks")
            } else {
                finish(error: "timed out waiting for frame")
            }
            return
        }
        if firstFrameAccepted {
            guard let window, let frame = acceptedFrame, let drawableAttempts else { return }
            let visible = window.window.isVisible && window.window.occlusionState.contains(.visible)
                && !window.window.isMiniaturized && window.window.isOnActiveSpace
            guard visible else { return }
            let contentSize = window.window.contentView?.bounds.size ?? .zero
            let scale = window.window.backingScaleFactor
            let sizeMatches = contentSize.width * scale == 800 && contentSize.height * scale == 600
            let attemptID = drawableAttempts.beginIfReady(
                now: DispatchTime.now().uptimeNanoseconds, visible: visible, sizeMatches: sizeMatches)
            guard let attemptID else { return }
            guard window.presentGraphicsDrawable(completion: { [weak self] pixels, presentedTime in
                self?.drawableFinished(id: attemptID, pixels: pixels, presentedTime: presentedTime, frame: frame)
            }) else {
                finish(error: "could not acquire the 800x600 drawable after the window became visible")
                return
            }
            return
        }
        _ = session.step(timeoutMs: 0)
        guard let frame = session.reader.screens.first?.lastFrame else {
            if session.reader.isTerminal { finish(error: "VMHost connection ended before the first frame") }
            return
        }
        firstFrameAccepted = true
        acceptedFrame = frame
        let expectedGeneration: UInt64 = config.isDDIProfile ? 2 : 1
        guard frame.width == 800, frame.height == 600, frame.generation == expectedGeneration,
              frame.modeChangeCount == 1, let window else {
            finish(error: "unexpected first frame metadata")
            return
        }
        // The DDI interpreter may need up to three minutes before its first frame.
        // Drawable acquisition and readback keep the ordinary ten-second limit.
        if config.isDDIProfile {
            deadline = min(deadline, DispatchTime.now().uptimeNanoseconds + 10_000_000_000)
        }
        drawableAttempts = DrawableReadbackAttempts(deadline: deadline)
        window.markGraphicsFrameReady()
    }

    private func drawableFinished(id: UInt64, pixels: [UInt8]?, presentedTime: Double?, frame: AcceptedFrame) {
        switch drawableAttempts?.complete(
            id: id, pixels: pixels, presentedTime: presentedTime,
            now: DispatchTime.now().uptimeNanoseconds
        ) ?? .ignored {
        case .retryNextTick:
            return
        case .accepted(let acceptedPixels):
            finish(frame: frame, pixels: acceptedPixels, presented: true)
        case .failed(let reason):
            finish(error: reason)
        case .ignored:
            return
        }
    }

    @objc private func windowWillClose(_ notification: Notification) {
        if !finished { finish(error: "window closed before drawable completion") }
    }

    private func finish(frame: AcceptedFrame? = nil, pixels: [UInt8]? = nil, presented: Bool = false, error: String? = nil) {
        guard !finished else { return }
        finished = true
        drawableAttempts?.stop()
        timer?.invalidate()
        timer = nil
        if let error {
            fputs("OD_GRAPHICS_DRAWABLE_DEBUG stage=\(firstFrameAccepted ? "callbacks-or-shutdown" : "frame") reason=\(error)\n", stderr)
        }
        let status = session?.shutdown() ?? 255
        let beforeWrite = DispatchTime.now().uptimeNanoseconds
        guard error == nil, let frame, let pixels, presented, status == 0, beforeWrite < deadline else {
            let failure = error ?? (status == 0 && beforeWrite >= deadline
                ? "shared deadline expired during VMHost shutdown" : "VMHost exit status \(status)")
            fputs("display-viewer: graphics drawable failed: \(failure)\n", stderr)
            Darwin.exit(1)
        }
        guard FileManager.default.createFile(atPath: path, contents: Data(pixels)) else {
            fputs("display-viewer: cannot write \(path)\n", stderr)
            Darwin.exit(1)
        }
        let scene = config.graphicsScene ?? 0
        fputs("OD_GRAPHICS_DRAWABLE scene=\(scene) generation=\(frame.generation) mode_change_count=\(frame.modeChangeCount) vmhost_status=\(status) width=800 height=600 presented=1\n", stderr)
        Darwin.exit(0)
    }
}
#endif

@main
struct DisplayViewerMain {
    static func main() {
        let config: ViewerConfig
        do {
            config = try ViewerConfig.parse(Array(CommandLine.arguments.dropFirst()))
        } catch {
            fputs("display-viewer: \(error)\n", stderr)
            exit(2)
        }
        if let watchMs = config.watchMs {
            do {
                try runWatch(config: config, watchMs: watchMs)
            } catch {
                fputs("display-viewer: \(error)\n", stderr)
                exit(1)
            }
            return
        }
        if let dumpPath = config.dumpPath {
            do {
                if let screen1Path = config.dumpScreen1Path {
                    try runPairedOffscreen(config: config, screen0Path: dumpPath, screen1Path: screen1Path)
                } else {
                    try runOffscreen(config: config, dumpPath: dumpPath)
                }
            } catch {
                fputs("display-viewer: \(error)\n", stderr)
                exit(1)
            }
            return
        }
#if OD_GRAPHICS_LAB
        if let dumpDrawablePath = config.dumpDrawablePath {
            let app = NSApplication.shared
            app.setActivationPolicy(.regular)
            let delegate = GraphicsDrawableDelegate(config: config, path: dumpDrawablePath)
            app.delegate = delegate
            app.run()
            return
        }
#endif
        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        let delegate = ViewerDelegate(config: config)
        app.delegate = delegate
        app.run()
    }
}
