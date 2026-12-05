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

    private func makeRunner(_ helper: String, displayFD: Int32? = nil) -> WindowsMachineRunner {
        var configuration = WindowsMachineRunner.Configuration(helperPath: helper, bundlePath: directory.path)
        configuration.useWatchdog = false
        configuration.keepExecutorDescriptor = true
        configuration.displayFD = displayFD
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
        func hello() {
            var bytes = Array("ODFT".utf8)
            bytes += [3, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0] // version 3, kind HELLO, reserved
            _ = bytes.withUnsafeBytes { Darwin.send(fd, $0.baseAddress, $0.count, 0) }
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
