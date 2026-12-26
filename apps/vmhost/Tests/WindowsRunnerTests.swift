import Darwin
import Foundation
import XCTest
import ODShared
import ODAtomics
@testable import od_vmhost

// The runner of profile 128 against shell scripts that play the helper, and the reader of the frame memory against a writer in another
// thread. REVIEW-vmhost A1 (a dropped connection gives a running machine SIGTERM and nothing else), A2 (a mode of the guest never closes
// the frame link; a fault of the executor is the "no signal" state, the machine runs on), and the seqlock under a real race.
// Run: `swift test --filter WindowsRunnerXCTests` from apps/.

final class WindowsRunnerXCTests: XCTestCase {
    private var directory: URL!

    override func setUpWithError() throws {
        directory = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("od-runner-tests-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws { try? FileManager.default.removeItem(at: directory) }

    private func script(_ body: String) throws -> String {
        let path = directory.appendingPathComponent("helper-\(UUID().uuidString).sh").path
        try ("#!/bin/sh\n" + body + "\n").write(toFile: path, atomically: true, encoding: .utf8)
        chmod(path, 0o755)
        return path
    }

    private func makeRunner(_ helper: String, displayFD: Int32? = nil, usbFD: Int32? = nil,
                            displayTestDisk: (path: String, sha256: String)? = nil) -> WindowsMachineRunner {
        var configuration = WindowsMachineRunner.Configuration(helperPath: helper, bundlePath: directory.path)
        configuration.useWatchdog = false
        let firmware = directory.appendingPathComponent("firmware.bin").path
        if !FileManager.default.fileExists(atPath: firmware) { FileManager.default.createFile(atPath: firmware, contents: Data(count: 16)) }
        configuration.firmwarePath = firmware
        configuration.keepExecutorDescriptor = true
        configuration.displayFD = displayFD
        configuration.usbStorageFD = usbFD
        configuration.displayTestDiskPath = displayTestDisk?.path
        configuration.displayTestDiskSHA256 = displayTestDisk?.sha256
        configuration.frameIntervalNs = 0
        return WindowsMachineRunner(configuration: configuration)
    }

    private func waitFor(_ what: String, timeout: TimeInterval = 5, _ condition: () -> Bool) {
        let deadline = Date(timeIntervalSinceNow: timeout)
        while !condition() && Date() < deadline { Thread.sleep(forTimeInterval: 0.02) }
        XCTAssertTrue(condition(), what)
    }

    // MARK: A1

    /// A running machine gets SIGTERM and nothing else at a drop of the connection: no SIGKILL after 0.5 s, the soft stop (NVRAM, TPM, the
    /// report) may take its time. `--stop-on-parent-exit` is passed to `run`.
    func testTeardownOfARunningMachineSendsSigtermOnlyAndNeverKills() throws {
        let out = directory.path
        let helper = try script("""
        echo "$$" > "\(out)/pid"
        echo "$@" > "\(out)/args"
        trap 'sleep 1.3; echo soft > "\(out)/exited"; exit 5' TERM
        i=0; while [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done # at most 20 s: a failed test leaks nothing
        """)
        let runner = makeRunner(helper)
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: .manual))
        waitFor("the helper started") { FileManager.default.fileExists(atPath: out + "/args") }
        let arguments = try String(contentsOfFile: out + "/args", encoding: .utf8)
        XCTAssertTrue(arguments.contains("--stop-on-parent-exit"), arguments)
        XCTAssertTrue(arguments.contains("--stop-on-sigterm"), arguments)
        XCTAssertTrue(arguments.contains("--input-fd 6 --frame-shm-fd 7"), arguments)
        XCTAssertTrue(arguments.contains("--firmware \(out)/firmware.bin"), "the firmware image is named explicitly: \(arguments)")
        XCTAssertFalse(arguments.contains("--parallel"), "a manual run gets no mode flag of its own: the executor's plan decides")
        let pid = pid_t(try String(contentsOfFile: out + "/pid", encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines))!
        let began = Date()
        runner.teardown()
        XCTAssertLessThan(Date().timeIntervalSince(began), 0.4, "the teardown does not wait for the machine")
        XCTAssertFalse(runner.isRunActive)
        // The old behavior killed the child 0.5 s after the signal; the soft stop of this one needs 1.3 s.
        Thread.sleep(forTimeInterval: 0.9)
        XCTAssertEqual(kill(pid, 0), 0, "still alive after 0.9 s: not killed")
        waitFor("the soft stop ran to its end", timeout: 5) { FileManager.default.fileExists(atPath: out + "/exited") }
    }

    func testRunPassesConfiguredVcpuCountWithoutInputChannels() throws {
        let out = directory.path
        let helper = try script("echo \"$@\" > \"\(out)/args\"\nexec sleep 30")
        let runner = makeRunner(helper)
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, vcpuCount: 4, installMode: .unattended))
        waitFor("the helper started") { FileManager.default.fileExists(atPath: out + "/args") }
        let arguments = try String(contentsOfFile: out + "/args", encoding: .utf8)
        XCTAssertTrue(arguments.contains("--vcpus 4"), arguments)
        XCTAssertFalse(arguments.contains("--input-fd"), "unattended execution creates no input or shared memory channel: \(arguments)")
        _ = runner.stopRun()
    }

    func testUSBChannelOnlyGoesToInteractiveRunner() throws {
        var sockets: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets), 0)
        defer { sockets.forEach { close($0) } }
        for (name, mode, expected) in [("interactive", InstallMode.manual, true), ("unattended", .unattended, false)] {
            let output = directory.appendingPathComponent("usb-" + name).path
            let helper = try script("echo \"$@\" > \"\(output)\"\nexec sleep 30")
            let runner = makeRunner(helper, usbFD: sockets[1])
            try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: mode))
            waitFor("helper arguments") { FileManager.default.fileExists(atPath: output) }
            let args = try String(contentsOfFile: output, encoding: .utf8)
            XCTAssertEqual(args.contains("--usb-storage-fd 8"), expected, args)
            _ = runner.stopRun()
        }
    }

    func testOnlyRunReceivesConfiguredNATMAC() throws {
        let out = directory.path
        let helper = try script("echo \"$@\" > \"\(out)/nat-args\"\nexec sleep 30")
        let runner = makeRunner(helper)
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: .unattended, natMAC: "02ae1908d5ee"))
        waitFor("the helper started") { FileManager.default.fileExists(atPath: out + "/nat-args") }
        let arguments = try String(contentsOfFile: out + "/nat-args", encoding: .utf8)
        XCTAssertTrue(arguments.contains("windows-install run"), arguments)
        XCTAssertTrue(arguments.contains("--nat-mac 02ae1908d5ee"), arguments)
        _ = runner.stopRun()
    }

    func testDataDisksArePassedInOrderOnlyToInstalledSystem() throws {
        for (label, mode) in [("installed", nil), ("install", InstallMode.manual)] as [(String, InstallMode?)] {
            let output = directory.appendingPathComponent("data-args-" + label).path
            let helper = try script("echo \"$@\" > \"\(output)\"\nexec sleep 30")
            let runner = makeRunner(helper)
            try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: mode,
                                                  dataDisks: ["data-one.raw", "data-two.raw"]))
            waitFor("helper arguments") { FileManager.default.fileExists(atPath: output) }
            let args = try String(contentsOfFile: output, encoding: .utf8)
            if mode == nil { XCTAssertTrue(args.contains("--data-disk data-one.raw --data-disk data-two.raw"), args) }
            else { XCTAssertFalse(args.contains("--data-disk"), args) }
            _ = runner.stopRun()
        }
    }

    func testStopRunPreservesFinalFlushFailureResult() throws {
        let ready = directory.appendingPathComponent("flush-ready").path
        try #"{"event":"result","ok":false,"exit_code":1,"outcome":"nvme_flush_failed","error":{"code":"nvme_flush"}}"#
            .write(toFile: ready + ".json", atomically: true, encoding: .utf8)
        let helper = try script("""
        trap 'cat "\(ready).json"; exit 1' TERM
        echo ready > "\(ready)"
        while :; do sleep 0.05; done
        """)
        let runner = makeRunner(helper)
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: nil))
        waitFor("helper ready") { FileManager.default.fileExists(atPath: ready) }
        let end = runner.stopRun()
        XCTAssertEqual(end.exit.code, 1)
        XCTAssertEqual(end.result?.outcome, "nvme_flush_failed")
        XCTAssertEqual(end.result?.errorCode, "nvme_flush")
        XCTAssertTrue(end.nvmeFlushFailed)
        XCTAssertFalse(runner.isRunActive)
    }

    func testRunPassesWindowsSetupEnvironmentForBothVcpuCounts() throws {
        let defaults = [
            ("OD_WINDOWS_2P_QUANTUM", "65536"),
            ("OD_WINDOWS_2P_SPIN_US", "0"),
            ("OD_TURBO_RETAIN_UPPER_WATCHES", "1"),
            ("OD_TURBO_WATCH_TABLES_ALL_HIT", "1"),
            ("OD_TURBO_POLL_SEGMENT", "4096"),
        ]
        let inherited = ProcessInfo.processInfo.environment
        let expected = defaults.map { key, value in inherited[key] ?? value }.joined(separator: "\n") + "\n"
        let variables = defaults.map { key, _ in "\"${\(key)-}\"" }.joined(separator: " ")
        for (count, mode) in [(2, .manual), (4, nil)] as [(UInt16, InstallMode?)] {
            let output = directory.appendingPathComponent("environment-\(count)").path
            let helper = try script("""
            printf '%s\\n' \(variables) > "\(output).tmp"
            /bin/mv "\(output).tmp" "\(output)"
            """)
            let runner = makeRunner(helper)
            defer { runner.teardown() }
            try runner.startRun(WindowsRunOptions(memoryMiB: 4096, vcpuCount: count, installMode: mode))
            waitFor("the helper recorded its environment for \(count) vCPUs") {
                FileManager.default.fileExists(atPath: output)
            }
            XCTAssertEqual(try String(contentsOfFile: output, encoding: .utf8), expected)
        }
    }

    /// No firmware image (none configured, or the file is gone): `START` cannot start the helper; the error is ENOENT, nothing is spawned.
    func testRunWithoutAFirmwareImageIsRefusedBeforeTheSpawn() throws {
        let out = directory.path
        let helper = try script("echo started > \"\(out)/started\"")
        for firmware in [nil, directory.appendingPathComponent("absent.bin").path] as [String?] {
            var configuration = WindowsMachineRunner.Configuration(helperPath: helper, bundlePath: directory.path)
            configuration.useWatchdog = false
            configuration.firmwarePath = firmware
            let runner = WindowsMachineRunner(configuration: configuration)
            XCTAssertThrowsError(try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: nil))) { error in
                XCTAssertEqual(error as? WindowsHelperError, .spawnFailed("the firmware image is not found", ENOENT))
            }
            XCTAssertFalse(runner.isRunActive)
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: out + "/started"))
    }

    /// An unattended run has no channels; a manual installation and the installed system have them. No mode passes `--parallel` or any
    /// other execution-mode flag: that is the plan's decision.
    func testRunArgumentsFollowTheModes() throws {
        let out = directory.path
        let helper = try script("echo \"$@\" > \"\(out)/args-$$\"; sleep 0.3")
        for (mode, wantChannels, wantReset, wantFast) in [(InstallMode.unattended, false, true, true), (.manual, true, true, true), (nil, true, false, false)] as [(InstallMode?, Bool, Bool, Bool)] {
            let runner = makeRunner(helper)
            try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: mode))
            waitFor("the helper started") { (try? FileManager.default.contentsOfDirectory(atPath: out).contains { $0.hasPrefix("args-") }) == true }
            let file = try XCTUnwrap(try FileManager.default.contentsOfDirectory(atPath: out).first { $0.hasPrefix("args-") })
            let arguments = try String(contentsOfFile: out + "/" + file, encoding: .utf8)
            try FileManager.default.removeItem(atPath: out + "/" + file)
            XCTAssertFalse(arguments.contains("--parallel"), "\(String(describing: mode)): \(arguments)")
            XCTAssertEqual(arguments.contains("--input-fd 6"), wantChannels, "\(String(describing: mode)): \(arguments)")
            XCTAssertEqual(arguments.contains("--frame-shm-fd 7"), wantChannels)
            XCTAssertEqual(arguments.contains("--reset-restarts 32"), wantReset)
            XCTAssertEqual(arguments.contains("--fast-storage"), wantFast, "\(String(describing: mode)): \(arguments)")
            XCTAssertFalse(arguments.contains("--budget") || arguments.contains("--mode"), arguments)
            runner.teardown()
        }
    }

    func testDisplayTestPCIArgumentsAreOnlyPassedForAnInstalledNoUSBNoDataRun() throws {
        let output = directory.appendingPathComponent("display-test-args").path
        let helper = try script("echo \"$@\" > \"\(output)\"; exec sleep 30")
        let runner = makeRunner(helper, displayTestDisk: ("/lab/display.raw", String(repeating: "a", count: 64)))
        defer { runner.teardown() }
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, vcpuCount: 4, installMode: nil))
        waitFor("helper arguments") { FileManager.default.fileExists(atPath: output) }
        let arguments = try String(contentsOfFile: output, encoding: .utf8)
        XCTAssertTrue(arguments.contains("--display-test-pci"), arguments)
        XCTAssertTrue(arguments.contains("--display-test-disk /lab/display.raw"), arguments)
        XCTAssertTrue(arguments.contains("--display-test-sha256 \(String(repeating: "a", count: 64))"), arguments)
        XCTAssertTrue(arguments.contains("--input-fd 6 --frame-shm-fd 7"), arguments)
        XCTAssertTrue(arguments.contains("--second-frame-shm-fd 9"), arguments)
        XCTAssertFalse(arguments.contains("--usb-storage-fd") || arguments.contains("--data-disk"), arguments)
        XCTAssertNotNil(runner.secondFramesForTests)
    }

    func testDisplayTestPCIRejectsInstallUSBDataAndUnsupportedVcpuConfigurations() throws {
        let helper = try script("echo spawned > \"\(directory.path)/display-test-spawned\"")
        let usb = open("/dev/null", O_RDONLY | O_CLOEXEC)
        defer { Darwin.close(usb) }
        for options in [
            WindowsRunOptions(memoryMiB: 4096, installMode: .manual),
            WindowsRunOptions(memoryMiB: 4096, vcpuCount: 2, installMode: nil, dataDisks: ["data.raw"]),
            WindowsRunOptions(memoryMiB: 4096, vcpuCount: 1, installMode: nil),
        ] {
            let runner = makeRunner(helper, displayTestDisk: ("/lab/display.raw", String(repeating: "b", count: 64)))
            XCTAssertThrowsError(try runner.startRun(options))
            XCTAssertFalse(runner.isRunActive)
        }
        let withUSB = makeRunner(helper, usbFD: usb,
                                 displayTestDisk: ("/lab/display.raw", String(repeating: "b", count: 64)))
        XCTAssertThrowsError(try withUSB.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: nil)))
        XCTAssertFalse(FileManager.default.fileExists(atPath: directory.path + "/display-test-spawned"))
    }

    /// A `status` with an `error` or with an exit code other than 0 is no answer about the state, even with a `start` in it (the runner
    /// reports `target_pristine: null`, no `start`, `error.code = io_error` and a nonzero code when it cannot tell the state of the target).
    func testAStatusWithAnErrorOrANonzeroExitIsUnavailable() throws {
        let start = #""start":{"action":"install","aux0":0}"#
        let line = #"{"event":"status","phase":"prepared","mode":"manual","attempt":1,"restarts":0"#
        let error = #""error":{"code":"io_error","message":"the target cannot be read"}"#
        for (body, expectation) in [
            ("echo '\(line),\(start)}'", "ok"),
            ("echo '\(line),\(start),\(error)}'", "io_error"),
            ("echo '\(line),\(start)}'; exit 1", "exit 1"),
            ("echo '\(line),\"target_pristine\":null,\(error)}'; exit 1", "the target cannot be read"),
        ] {
            let runner = makeRunner(try script(body))
            if expectation == "ok" {
                XCTAssertEqual(try runner.queryStatus(bootMedia: true).start?.action, .install)
            } else {
                XCTAssertThrowsError(try runner.queryStatus(bootMedia: true), body) { thrown in
                    XCTAssertTrue("\(thrown)".contains(expectation), "\(thrown)")
                }
            }
        }
    }

    /// The same line through the real parsing and the lifecycle: `START` is `io_error` with the runner's message and nothing runs.
    func testStartWithAnUnreadableStatusIsAnIoErrorAndRunsNothing() throws {
        let helper = try script("""
        case "$*" in
        *--boot-media*) echo '{"event":"status","phase":"none","target_pristine":null,"error":{"code":"io_error","message":"the target cannot be read"}}'; exit 1;;
        *) echo '{"event":"status","phase":"none"}';;
        esac
        """)
        let runner = makeRunner(helper)
        let lifecycle = Lifecycle(runner: FakeProfileRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, windows: runner)
        func send(_ request: ControlV2Request, id: UInt32) throws -> LifecycleOutput {
            try lifecycle.handle(ControlV2Received(frame: ControlV2Frame(request: request, requestID: id), descriptor: nil))
        }
        _ = try send(.hello, id: 0)
        let configure = ControlV2Configure(machineProfile: 128, memoryMiB: 4096, vcpuCount: 2, displayScreens: 1, bootMedia: 1,
                                           disks: [.init(source: 1, format: 1, writable: 1, name: Array("system.raw".utf8))])
        _ = try send(.configure(configure), id: 1)
        let output = try send(.start(operationID: 0), id: 2)
        var report: ControlV2ErrorReport?
        for frame in output.frames { if case .error(let found) = try ControlV2Response.parse(frame) { report = found } }
        XCTAssertEqual(report?.code, ControlV2ErrorCode.ioError.rawValue)
        let detail = String(decoding: report?.detail ?? [], as: UTF8.self)
        XCTAssertTrue(detail.contains("the target cannot be read"), detail)
        XCTAssertFalse(runner.isRunActive, "no run was started")
        runner.teardown()
    }

    /// `prepare` keeps the short rule: SIGTERM, 500 ms, SIGKILL.
    func testTeardownOfAPrepareChildKillsAfterTheGrace() throws {
        let out = directory.path
        let helper = try script("""
        echo "$$" > "\(out)/prepare-pid"
        trap '' TERM
        i=0; while [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done # at most 20 s: a failed test leaks nothing
        """)
        let runner = makeRunner(helper)
        let iso = open("/dev/null", O_RDONLY | O_CLOEXEC)
        defer { Darwin.close(iso) }
        try runner.beginPrepare(WindowsPrepareRequest(bootMediaDescriptor: iso, mode: .manual, user: [], password: ControlV2Secret(bytes: [])))
        waitFor("the helper started") { FileManager.default.fileExists(atPath: out + "/prepare-pid") }
        let pid = pid_t(try String(contentsOfFile: out + "/prepare-pid", encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines))!
        let began = Date()
        runner.teardown()
        let took = Date().timeIntervalSince(began)
        XCTAssertGreaterThanOrEqual(took, 0.45)
        XCTAssertLessThan(took, 3)
        XCTAssertEqual(kill(pid, 0), -1, "the prepare child is gone")
    }

    // MARK: A2

    /// The ODFT peer of the tests: sends HELLO and reads what the runner queues.
    private final class Peer {
        let fd: Int32
        init(_ fd: Int32) { self.fd = fd }
        func hello(version: UInt16 = 3) {
            var bytes = Array("ODFT".utf8)
            bytes += [UInt8(version), 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0] // version, kind HELLO, reserved
            _ = bytes.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
        }
        func modeRequest(width: UInt32, height: UInt32) {
            let request = try! XCTUnwrap(DisplayModeRequest(width: width, height: height))
            _ = request.bytes.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
        }
        /// Everything that is readable now.
        func drain() -> [UInt8] {
            var all = [UInt8]()
            var chunk = [UInt8](repeating: 0, count: 4096)
            while true {
                let n = chunk.withUnsafeMutableBytes { Darwin.recv(fd, $0.baseAddress, $0.count, Int32(MSG_DONTWAIT)) }
                if n <= 0 { break }
                all += chunk[0..<n]
            }
            return all
        }
    }

    private struct Streaming {
        let runner: WindowsMachineRunner
        let peer: Peer
        let executor: ExecutorFrameWriterForTests
        let keepAlive: [Int32]
    }

    private func streaming() throws -> Streaming {
        var pair: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &pair), 0)
        let helper = try script("i=0; while [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done # at most 20 s: a failed test leaks nothing")
        let runner = makeRunner(helper, displayFD: pair[0])
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: .manual))
        try runner.start(profile: 128, screens: 1)
        let frames = try XCTUnwrap(runner.framesForTests)
        let peer = Peer(pair[1])
        peer.hello()
        XCTAssertNotEqual(runner.displayPollEvents, 0)
        runner.serviceDisplay(revents: Int16(POLLIN))
        XCTAssertNotNil(runner.displayDescriptor, "the link streams after HELLO")
        _ = peer.drain()
        return Streaming(runner: runner, peer: peer, executor: try ExecutorFrameWriterForTests(reader: frames), keepAlive: pair)
    }

    /// A mode above the old 1920 x 1080 limit of the writer: published, the link stays open, no mark.
    func testAModeLargerThanFullHdIsPublishedAndTheLinkStaysOpen() throws {
        let s = try streaming()
        defer { s.runner.teardown(); s.keepAlive.forEach { Darwin.close($0) } }
        s.executor.publish(epoch: 1, width: 2560, height: 1440, seed: 0x5A)
        try s.runner.pollOnce()
        XCTAssertEqual(s.runner.framesPublished, 1, "a 2560 x 1440 frame is published")
        XCTAssertNotNil(s.runner.displayDescriptor, "the link is open")
        XCTAssertFalse(s.runner.screenModeUnsupported)
        // The largest mode of the device too.
        s.executor.publish(epoch: 2, width: 4096, height: 2304, seed: 0x6B)
        try s.runner.pollOnce()
        XCTAssertEqual(s.runner.framesPublished, 2)
        XCTAssertNotNil(s.runner.displayDescriptor)
        XCTAssertFalse(s.peer.drain().isEmpty, "the viewer was sent MODE and FRAME")
    }

    /// ODFT v4 accepts one ODMR record and forwards it as an atomic 64-byte ODEI v2 record to the executor pipe.
    func testV4ModeRequestTravelsFromSocketToV2ExecutorPipe() throws {
        let output = directory.appendingPathComponent("mode-request.bin").path
        let helper = try script("""
        python3 -c 'import os; b=bytearray(); exec("while len(b)<80:\\n chunk=os.read(6,80-len(b))\\n if not chunk: break\\n b.extend(chunk)"); open("\(output)", "wb").write(b)'
        """)
        var pair: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &pair), 0)
        let runner = makeRunner(helper, displayFD: pair[0])
        defer { runner.teardown() }
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: .manual))
        try runner.start(profile: 128, screens: 1)
        let reader = FrameReader(fd: pair[1], protocolVersion: 4)
        defer { reader.teardown() }
        reader.start(announceTimeoutMs: 10_000)
        _ = reader.pump(timeoutMs: 0, copy: { _, _, _ in false })
        runner.serviceDisplay(revents: Int16(POLLIN))
        waitFor("FrameReader accepts the v4 announcement and mode") {
            _ = reader.pump(timeoutMs: 10, copy: { _, _, _ in false })
            return reader.state == .noSignal
        }
        XCTAssertEqual(reader.state, .noSignal, "the v4 ANNOUNCE and inactive MODE were accepted by the real FrameReader")
        XCTAssertTrue(reader.requestDisplayMode(try XCTUnwrap(DisplayModeRequest(width: 1280, height: 720))))
        _ = reader.pump(timeoutMs: 0, copy: { _, _, _ in false })
        runner.serviceDisplay(revents: Int16(POLLIN))
        XCTAssertTrue(runner.serviceOwnerSafePoint())
        waitFor("the executor captured the ODEI record") { FileManager.default.fileExists(atPath: output) }
        let bytes = try Data(contentsOf: URL(fileURLWithPath: output))
        XCTAssertEqual(bytes.count, 80)
        guard bytes.count == 80 else { return XCTFail("short executor input capture: \(bytes.count) bytes") }
        XCTAssertEqual(Array(bytes[0..<16]), ExecutorInputPipe.header(version: 2))
        XCTAssertEqual(Array(bytes[16..<20]), Array("ODMR".utf8))
        XCTAssertEqual(Array(bytes[24..<28]), [0x00, 0x05, 0x00, 0x00])
        XCTAssertEqual(Array(bytes[28..<32]), [0xd0, 0x02, 0x00, 0x00])
        XCTAssertEqual(Array(bytes[32..<80]), [UInt8](repeating: 0, count: 48))
    }

    /// A fault of the executor (a broken header): reading stops, the link stays open, the viewer is told "no signal" (an inactive MODE), the
    /// machine runs on and the cause is in the log.
    func testAFaultOfTheExecutorIsNoSignalAndTheMachineRunsOn() throws {
        let s = try streaming()
        defer { s.runner.teardown(); s.keepAlive.forEach { Darwin.close($0) } }
        s.executor.publish(epoch: 3, width: 640, height: 480, seed: 1)
        try s.runner.pollOnce()
        XCTAssertEqual(s.runner.framesPublished, 1)
        _ = s.peer.drain()
        s.executor.publish(epoch: 2, width: 640, height: 480, seed: 2) // the epoch goes back: a violation of the contract
        try s.runner.pollOnce()
        XCTAssertNotNil(s.runner.framesFaultDescription)
        XCTAssertTrue(s.runner.isRunActive, "the machine keeps running")
        XCTAssertNotNil(s.runner.displayDescriptor, "the link is not closed")
        let bytes = s.peer.drain()
        // MODE: header (16 bytes), payload (32): count u64, flags u32 at message offset 24; ACTIVE = bit 0.
        XCTAssertGreaterThanOrEqual(bytes.count, 48)
        XCTAssertEqual(bytes[24] & 1, 0, "an inactive MODE: no signal")
        // Reading has stopped: a later valid publication is not shown.
        s.executor.publish(epoch: 9, width: 640, height: 480, seed: 3)
        try s.runner.pollOnce()
        XCTAssertEqual(s.runner.framesPublished, 1)
    }

    func testDisplayTestPCIReadsAndPublishesTwoIndependentFrames() throws {
        var pair: [Int32] = [-1, -1]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &pair), 0)
        let helper = try script("exec sleep 30")
        let runner = makeRunner(helper, displayFD: pair[0],
                                displayTestDisk: ("/lab/display.raw", String(repeating: "c", count: 64)))
        defer { runner.teardown() }
        try runner.startRun(WindowsRunOptions(memoryMiB: 4096, installMode: nil))
        try runner.start(profile: ControlV2Configure.windowsX64Profile, screens: 2)
        let first = try XCTUnwrap(runner.framesForTests)
        let second = try XCTUnwrap(runner.secondFramesForTests)
        let firstProducer = try ExecutorFrameWriterForTests(reader: first)
        let secondProducer = try ExecutorFrameWriterForTests(reader: second)
        let reader = FrameReader(fd: pair[1], protocolVersion: 4)
        defer { reader.teardown() }
        XCTAssertThrowsError(try runner.start(profile: ControlV2Configure.windowsX64Profile, screens: 1),
                             "a two-ODEF lab run cannot start as a one-screen profile")
        reader.start(announceTimeoutMs: 10_000)
        _ = reader.pump(timeoutMs: 0, copy: { _, _, _ in true })
        runner.serviceDisplay(revents: Int16(POLLIN))
        waitFor("both screen objects are announced") {
            _ = reader.pump(timeoutMs: 10, copy: { _, _, _ in true })
            return reader.screens.count == 2 && reader.connection == .noSignal
        }

        firstProducer.publish(epoch: 3, width: 16, height: 8, seed: 0x31)
        secondProducer.publish(epoch: 7, width: 20, height: 10, seed: 0x72)
        try runner.pollOnce()
        var accepted: [Int: UInt8] = [:]
        for _ in 0..<20 {
            _ = reader.pump(timeoutMs: 10) { screen, pixels, _ in
                accepted[screen] = pixels.assumingMemoryBound(to: UInt8.self).pointee
                return true
            }
            if accepted.count == 2 { break }
        }
        XCTAssertEqual(accepted[0], 0x31)
        XCTAssertEqual(accepted[1], 0x72)
        XCTAssertEqual(runner.framesPublished, 1)
        XCTAssertEqual(runner.secondFramesPublished, 1)
        XCTAssertEqual(reader.screens.count, 2)

        let secondaryFrame = try XCTUnwrap(reader.screens[1].lastFrame)
        firstProducer.publish(epoch: 4, width: 24, height: 12, seed: 0x42) // only screen 0 changes mode
        try runner.pollOnce()
        for _ in 0..<20 {
            _ = reader.pump(timeoutMs: 10) { screen, pixels, _ in
                accepted[screen] = pixels.assumingMemoryBound(to: UInt8.self).pointee
                return true
            }
            if reader.screens[0].lastFrame?.modeChangeCount == 4 { break }
        }
        XCTAssertEqual(accepted[0], 0x42)
        XCTAssertEqual(reader.screens[1].lastFrame, secondaryFrame,
                       "a screen 0 mode change must leave screen 1's generation and epoch intact")
        XCTAssertEqual(accepted[1], 0x72, "screen 1 retains its original pixels")

        secondProducer.publish(epoch: 8, width: 20, height: 10, seed: 0x74)
        try runner.pollOnce()
        for _ in 0..<20 {
            _ = reader.pump(timeoutMs: 10) { screen, pixels, _ in
                accepted[screen] = pixels.assumingMemoryBound(to: UInt8.self).pointee
                return true
            }
            if reader.screens[1].lastFrame?.modeChangeCount == 8 { break }
        }
        let nextSecondaryFrame = try XCTUnwrap(reader.screens[1].lastFrame)
        XCTAssertEqual(nextSecondaryFrame.generation, secondaryFrame.generation + 1,
                       "screen 1 generation must advance by one despite a screen 0 publication")
        XCTAssertEqual(accepted[1], 0x74)

        secondProducer.publish(epoch: 7, width: 20, height: 10, seed: 0x73) // only screen 1 regresses its epoch
        try runner.pollOnce()
        XCTAssertNil(runner.framesFaultDescription)
        XCTAssertNotNil(runner.secondFramesFaultDescription)
        XCTAssertEqual(runner.framesPublished, 2)
        XCTAssertEqual(runner.secondFramesPublished, 2)
        XCTAssertTrue(runner.isRunActive)
        for _ in 0..<20 {
            _ = reader.pump(timeoutMs: 10, copy: { _, _, _ in true })
            if reader.windowState(screen: 1) == .noSignal { break }
        }
        XCTAssertEqual(reader.windowState(screen: 0), .showing)
        XCTAssertEqual(reader.windowState(screen: 1), .noSignal)
    }

    func testDualPCIDisplayGuest() throws {
        guard let labPath = ProcessInfo.processInfo.environment["OD_DUAL_EFI_LAB"],
              labPath.hasPrefix("/"), !labPath.contains("\0") else {
            throw XCTSkip("set OD_DUAL_EFI_LAB to the private absolute directory containing lab.json")
        }
        struct Lab: Decodable {
            let runner: String
            let firmware: String
            let payload: String
            let sha256: String
        }
        let directory = URL(fileURLWithPath: labPath, isDirectory: true)
        let lab = try JSONDecoder().decode(Lab.self, from: Data(contentsOf: directory.appendingPathComponent("lab.json")))
        for path in [lab.runner, lab.firmware, lab.payload] {
            XCTAssertTrue(path.hasPrefix("/"), "lab.json paths must be absolute")
            XCTAssertFalse(path.contains("\0"), "lab.json paths cannot contain NUL")
            XCTAssertTrue(FileManager.default.fileExists(atPath: path), "missing lab input: \(path)")
        }
        XCTAssertEqual(lab.sha256.utf8.count, 64)
        XCTAssertTrue(lab.sha256.utf8.allSatisfy {
            (48...57).contains($0) || (65...70).contains($0) || (97...102).contains($0)
        })
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.appendingPathComponent("EFI.odvm").path),
                      "the lab directory must contain its synthetic EFI.odvm bundle")

        var sockets: [Int32] = [-1, -1]
        guard socketpair(AF_UNIX, SOCK_STREAM, 0, &sockets) == 0 else {
            return XCTFail("socketpair failed: errno \(errno)")
        }
        var configuration = WindowsMachineRunner.Configuration(
            helperPath: lab.runner, bundlePath: directory.appendingPathComponent("EFI.odvm").path)
        configuration.firmwarePath = lab.firmware
        configuration.displayFD = sockets[0]
        configuration.displayTestDiskPath = lab.payload
        configuration.displayTestDiskSHA256 = lab.sha256
        configuration.keepExecutorDescriptor = false
        configuration.useWatchdog = false
        let runner = WindowsMachineRunner(configuration: configuration)
        defer { runner.teardown() } // WindowsMachineRunner owns sockets[0].
        let reader = FrameReader(fd: sockets[1], protocolVersion: 4)
        defer { reader.teardown() } // FrameReader owns sockets[1].

        try runner.startRun(WindowsRunOptions(memoryMiB: 512, vcpuCount: 2, installMode: nil))
        try runner.start(profile: ControlV2Configure.windowsX64Profile, screens: 2)
        reader.start(announceTimeoutMs: 900_000)

        let oldPixel: [UInt8] = [0x20, 0x40, 0xe0, 0x00]
        let secondaryPixel: [UInt8] = [0xe0, 0x40, 0x20, 0x00]
        let newPixel: [UInt8] = [0x20, 0xd0, 0x20, 0x00]
        var primaryBaseline: [UInt8]?
        var primaryBaselineFrame: AcceptedFrame?
        var secondaryBaseline: [UInt8]?
        var secondaryBaselineFrame: AcceptedFrame?
        var resizeRequested = false
        var resizedPrimary = false
        var resizedPrimaryFrame: AcceptedFrame?
        var runnerExit: WindowsRunExit?
        var postExitDeadline: Date?
        let deadline = Date(timeIntervalSinceNow: 900)

        while Date() < deadline && (postExitDeadline == nil || Date() < postExitDeadline!) {
            let requestedEvents = runner.displayPollEvents
            if requestedEvents != 0 {
                var descriptor = pollfd(fd: sockets[0], events: requestedEvents, revents: 0)
                if Darwin.poll(&descriptor, 1, 1) > 0 { runner.serviceDisplay(revents: descriptor.revents) }
            }
            _ = reader.pump(timeoutMs: 0) { screen, pointer, frame in
                guard (screen == 0 && frame.width == 640 && frame.height == 480 && primaryBaseline == nil)
                        || (screen == 1 && frame.width == 640 && frame.height == 480 && secondaryBaseline == nil)
                        || (screen == 0 && frame.width == 800 && frame.height == 600)
                        || (screen == 1 && secondaryBaseline != nil) else { return true }
                let pixels = Array(UnsafeBufferPointer(start: pointer.assumingMemoryBound(to: UInt8.self),
                                                       count: frame.stride * frame.height))
                func isSolid(_ color: [UInt8]) -> Bool {
                    stride(from: 0, to: pixels.count, by: 4).allSatisfy {
                        pixels[$0] == color[0] && pixels[$0 + 1] == color[1]
                            && pixels[$0 + 2] == color[2] && pixels[$0 + 3] == color[3]
                    }
                }
                if screen == 0, frame.width == 640, frame.height == 480, isSolid(oldPixel), primaryBaseline == nil {
                    primaryBaseline = pixels
                    primaryBaselineFrame = frame
                } else if screen == 1, frame.width == 640, frame.height == 480, isSolid(secondaryPixel), secondaryBaseline == nil {
                    secondaryBaseline = pixels
                    secondaryBaselineFrame = frame
                } else if screen == 0, resizeRequested, !reader.connection.isTerminal,
                          primaryBaseline != nil, secondaryBaseline != nil,
                          let baselineFrame = primaryBaselineFrame, frame.modeChangeCount > baselineFrame.modeChangeCount,
                          frame.width == 800, frame.height == 600, isSolid(newPixel) {
                    resizedPrimary = true
                    resizedPrimaryFrame = frame
                } else if screen == 1, let baseline = secondaryBaseline, let baselineFrame = secondaryBaselineFrame {
                    XCTAssertEqual(frame.width, baselineFrame.width)
                    XCTAssertEqual(frame.height, baselineFrame.height)
                    XCTAssertEqual(frame.modeChangeCount, baselineFrame.modeChangeCount)
                    XCTAssertTrue(pixels.elementsEqual(baseline), "screen 1 pixels changed during screen 0 resize")
                    XCTAssertLessThanOrEqual(frame.generation, baselineFrame.generation + 1,
                                              "allow at most one same-mode final doorbell on screen 1")
                }
                return true
            }
            if !resizeRequested, primaryBaseline != nil, secondaryBaseline != nil {
                resizeRequested = reader.requestDisplayMode(try XCTUnwrap(DisplayModeRequest(width: 800, height: 600)))
            }
            _ = runner.serviceOwnerSafePoint()
            try runner.pollOnce()
            if runnerExit == nil, let exit = runner.pollRun().exit {
                runnerExit = exit
                postExitDeadline = Date(timeIntervalSinceNow: 2)
            }
            if runnerExit != nil && resizedPrimary { break }
            Thread.sleep(forTimeInterval: 0.001)
        }

        let diagnostics = "runnerExit=\(String(describing: runnerExit?.exit)), stderr=\(runnerExit?.stderrTail ?? "<running or unavailable>"), "
            + "frames0=\(runner.framesPublished), frames1=\(runner.secondFramesPublished), reader=\(reader.state)"
        XCTAssertNotNil(primaryBaseline, "screen 0 must publish a full 640x480 GOP frame; \(diagnostics)")
        XCTAssertNotNil(secondaryBaseline, "screen 1 must publish a full 640x480 GOP frame; \(diagnostics)")
        XCTAssertTrue(resizeRequested, "the v4 request must follow both baseline frames; \(diagnostics)")
        XCTAssertTrue(resizedPrimary, "screen 0 must publish a changed-epoch 800x600 frame after resize; \(diagnostics)")
        XCTAssertEqual(secondaryBaselineFrame?.width, 640)
        XCTAssertEqual(secondaryBaselineFrame?.height, 480)
        var replayedPixels: [UInt8]?
        var replayedFrame: AcceptedFrame?
        _ = reader.replayLatestFrame(screen: 1) { _, pixels, frame in
            replayedFrame = frame
            replayedPixels = Array(UnsafeBufferPointer(start: pixels.assumingMemoryBound(to: UInt8.self),
                                                       count: frame.stride * frame.height))
            return true
        }
        XCTAssertEqual(replayedFrame?.width, secondaryBaselineFrame?.width)
        XCTAssertEqual(replayedFrame?.height, secondaryBaselineFrame?.height)
        XCTAssertEqual(replayedFrame?.modeChangeCount, secondaryBaselineFrame?.modeChangeCount)
        if let baseline = secondaryBaseline, let replayed = replayedPixels {
            XCTAssertEqual(replayed.count, baseline.count)
            XCTAssertTrue(replayed.elementsEqual(baseline), "screen 1 replayed pixels must match its baseline")
        } else {
            XCTFail("screen 1 replay must provide a full baseline frame")
        }
        if let generation = replayedFrame?.generation, let baseline = secondaryBaselineFrame?.generation {
            XCTAssertLessThanOrEqual(generation, baseline + 1, "allow at most one same-mode final doorbell")
        }
        XCTAssertEqual(reader.windowState(screen: 0), .showing, diagnostics)
        XCTAssertEqual(reader.windowState(screen: 1), .showing, diagnostics)
        func report(_ frame: AcceptedFrame?) -> String {
            guard let frame else { return "missing" }
            return "\(frame.width)x\(frame.height) epoch=\(frame.modeChangeCount) gen=\(frame.generation)"
        }
        fputs("dual-pci-display: primary=\(report(primaryBaselineFrame)) secondary=\(report(secondaryBaselineFrame)) "
              + "resized=\(report(resizedPrimaryFrame)) secondary-replay=\(report(replayedFrame))\n", stderr)
        let exit = try XCTUnwrap(runnerExit, "the real runner must exit within 900 seconds; \(diagnostics)")
        XCTAssertTrue(exit.exit.exitedNormally)
        XCTAssertEqual(exit.exit.code, 0)
        XCTAssertEqual(exit.result?.ok, true)
    }

    // MARK: seqlock under a real race

    /// A writer in another thread publishes uniform frames as fast as it can (EXECUTOR_CHANNELS_V1 3.2, with the atomics of the protocol); the
    /// reader never accepts a torn copy: every accepted copy is one pattern, the one of the generation in the header of the slot.
    func testSeqlockReadUnderARealWriterNeverShowsATornFrame() throws {
        let width: UInt32 = 256, height: UInt32 = 128 // 128 KiB: a copy is long enough to be hit by the writer
        let reader = try ExecutorFrameReader(slotCapacity: ExecutorFrameLayout.slotCapacity(width: Int(width), height: Int(height)))
        let writer = try ExecutorFrameWriterForTests(reader: reader)
        let stop = NSLock()
        var stopped = false
        var published: UInt64 = 0
        let finished = DispatchSemaphore(value: 0)
        Thread.detachNewThread {
            var generation: UInt64 = 0
            while true {
                stop.lock(); let done = stopped; stop.unlock()
                if done { break }
                generation += 1
                writer.publishAtomically(epoch: 1, width: width, height: height, seed: UInt8(truncatingIfNeeded: generation))
            }
            stop.lock(); published = generation; stop.unlock()
            finished.signal()
        }
        var accepted = 0, rejected = 0, polls = 0
        var pixels = [UInt8](repeating: 0, count: Int(width) * 4 * Int(height))
        let end = Date(timeIntervalSinceNow: 1.5)
        while Date() < end {
            polls += 1
            guard case .slot(let slot, let index) = reader.poll() else { continue }
            let ok = pixels.withUnsafeMutableBufferPointer { reader.copyPixels(slotIndex: index, slot: slot, into: $0.baseAddress!, length: $0.count) }
            if !ok { rejected += 1; continue }
            accepted += 1
            let seed = pixels[0]
            XCTAssertTrue(pixels.allSatisfy { $0 == seed }, "a torn frame was accepted at poll \(polls)")
            XCTAssertEqual(seed, UInt8(truncatingIfNeeded: slot.generation), "the pixels are the ones of the generation in the header")
        }
        stop.lock(); stopped = true; stop.unlock()
        finished.wait()
        XCTAssertGreaterThan(accepted, 50, "polls \(polls), rejected \(rejected)")
        stop.lock(); XCTAssertGreaterThan(published, 1000); stop.unlock()
    }
}

/// The executor of the tests with the memory orders of EXECUTOR_CHANNELS_V1 3.2 (the plain `FakeExecutor` of the other tests is not safe
/// across threads).
final class ExecutorFrameWriterForTests {
    private let base: UnsafeMutableRawPointer
    private let size: Int
    private let capacity: Int
    private var generation: UInt64 = 0
    private var current = 0
    private var seq = [UInt64](repeating: 0, count: 2)

    init(reader: ExecutorFrameReader) throws {
        capacity = reader.slotCapacity
        size = ExecutorFrameLayout.objectSize(capacity: capacity)
        let mapped = mmap(nil, size, PROT_READ | PROT_WRITE, MAP_SHARED, reader.executorFD, 0)
        guard let mapped, mapped != UnsafeMutableRawPointer(bitPattern: -1) else { throw ExecutorChannelError.setup("mmap errno \(errno)") }
        base = mapped
    }
    deinit { munmap(base, size) }

    private func word64(_ offset: Int) -> UnsafeMutablePointer<UInt64> { base.advanced(by: offset).assumingMemoryBound(to: UInt64.self) }
    private func word32(_ offset: Int) -> UnsafeMutablePointer<UInt32> { base.advanced(by: offset).assumingMemoryBound(to: UInt32.self) }

    /// Section 3.2 in the order of the protocol: odd `seq` (relaxed) + release fence, pixels and header, even `seq` (release), then
    /// `current_slot` (relaxed) and `generation` (release).
    func publishAtomically(epoch: UInt64, width: UInt32, height: UInt32, seed: UInt8) {
        let slot = generation == 0 ? 0 : 1 - current
        let slotBase = ExecutorFrameLayout.slotOffset(slot, capacity: capacity)
        seq[slot] += 1
        odft_store_relaxed_u64(word64(slotBase), seq[slot].littleEndian)
        odft_fence_release()
        memset(base + slotBase + ExecutorFrameLayout.page, Int32(seed), Int(width) * 4 * Int(height))
        generation += 1
        odft_store_relaxed_u64(word64(slotBase + 8), generation.littleEndian)
        odft_store_relaxed_u64(word64(slotBase + 16), epoch.littleEndian)
        odft_store_relaxed_u32(word32(slotBase + 24), width.littleEndian)
        odft_store_relaxed_u32(word32(slotBase + 28), height.littleEndian)
        odft_store_relaxed_u32(word32(slotBase + 32), (width * 4).littleEndian)
        odft_store_relaxed_u32(word32(slotBase + 36), UInt32(1).littleEndian)
        odft_store_relaxed_u64(word64(slotBase + 40), generation.littleEndian)
        seq[slot] += 1
        odft_store_release_u64(word64(slotBase), seq[slot].littleEndian)
        odft_store_relaxed_u32(word32(ExecutorFrameLayout.currentSlotOffset), UInt32(slot).littleEndian)
        odft_store_release_u64(word64(ExecutorFrameLayout.generationOffset), generation.littleEndian)
        current = slot
    }

    /// Same as `publishAtomically` for the single-threaded tests that read after the call returns.
    func publish(epoch: UInt64, width: UInt32, height: UInt32, seed: UInt8) {
        publishAtomically(epoch: epoch, width: width, height: height, seed: seed)
    }
}
