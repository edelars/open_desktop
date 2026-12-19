import Darwin
import Foundation
import XCTest
import ODShared
import ODHostABI
@testable import od_vmhost

// Profile 128 on the VMHost side (slice 6): the conversion of an ODIT record into `od_input_event_v1`, the input pipe of the executor, the
// reader of the frame memory (seqlock, epoch, torn copy), the parsing of the lines of `od-runner`, the process of the helper, and
// `GUEST_DELIVERY` / START of `Lifecycle` against a fake helper. No Windows, no Rust: the executor is played by these tests.
// Run: `swift test --filter WindowsExecutorXCTests` from apps/.

final class WindowsExecutorXCTests: XCTestCase {
    // MARK: encoder

    private func le32(_ bytes: [UInt8], _ offset: Int) -> UInt32 { bytes[offset..<offset + 4].enumerated().reduce(0) { $0 | UInt32($1.element) << (8 * UInt32($1.offset)) } }
    private func le64(_ bytes: [UInt8], _ offset: Int) -> UInt64 { bytes[offset..<offset + 8].enumerated().reduce(0) { $0 | UInt64($1.element) << (8 * UInt64($1.offset)) } }
    private func le16(_ bytes: [UInt8], _ offset: Int) -> UInt16 { UInt16(bytes[offset]) | UInt16(bytes[offset + 1]) << 8 }

    func testAbiVersionOfTheEncoderIsTheOneOfTheRustAdapter() {
        XCTAssertEqual(InputEventEncoderV1.abiVersion, vmhost_input_abi_version_v1())
        XCTAssertEqual(InputEventEncoderV1.recordSize, 64)
    }

    func testKeyAndFocusRecords() throws {
        guard case .record(let key, false) = InputEventEncoderV1.encode(.usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: true)),
                                                                        lastAbsoluteEpoch: nil, currentEpoch: nil) else { return XCTFail("key") }
        XCTAssertEqual(key.count, 64)
        XCTAssertEqual(le32(key, 0), InputEventEncoderV1.abiVersion)
        XCTAssertEqual(le32(key, 4), 64)
        XCTAssertEqual(le32(key, 8), InputEventEncoderV1.Kind.key.rawValue)
        XCTAssertEqual(le16(key, 24), InputUsagePage.keyboard)
        XCTAssertEqual(le16(key, 26), 0x04)
        XCTAssertEqual(le32(key, 28), 1)
        XCTAssertEqual(key[44...], [UInt8](repeating: 0, count: 20)[...], "reserved is zero")
        guard case .record(let lost, false) = InputEventEncoderV1.encode(.focus(gained: false), lastAbsoluteEpoch: 5, currentEpoch: 5) else { return XCTFail("focus") }
        XCTAssertEqual(le32(lost, 8), InputEventEncoderV1.Kind.focusLost.rawValue)
        XCTAssertEqual(InputEventEncoderV1.encode(.focus(gained: true), lastAbsoluteEpoch: nil, currentEpoch: nil), .skip(.focusGained))
    }

    func testAbsoluteMotionNeedsTheCurrentEpochAndAButtonNeedsAPosition() throws {
        var motion = InputMotion()
        motion.absValid = true; motion.modeChangeCount = 7; motion.absX = 100; motion.absY = 200; motion.absWidth = 1920; motion.absHeight = 1080
        guard case .record(let bytes, false) = InputEventEncoderV1.encode(.motion(motion), lastAbsoluteEpoch: nil, currentEpoch: 7) else { return XCTFail("motion") }
        XCTAssertEqual(le32(bytes, 8), InputEventEncoderV1.Kind.pointerMotion.rawValue)
        XCTAssertEqual(le32(bytes, 12) & InputEventEncoderV1.absoluteValidFlag, 1)
        XCTAssertEqual(le64(bytes, 16), 7)
        // The absolute coordinates are scaled to 0...32767 by the UI side: here they are passed as given (<= 32767).
        XCTAssertEqual(le16(bytes, 32), 100)
        XCTAssertEqual(le16(bytes, 34), 200)
        // A stale epoch without a wheel is no event; with a wheel the absolute part is dropped and the wheel remains.
        XCTAssertEqual(InputEventEncoderV1.encode(.motion(motion), lastAbsoluteEpoch: nil, currentEpoch: 8), .skip(.staleAbsolute))
        motion.wheel = 3
        guard case .record(let wheelOnly, true) = InputEventEncoderV1.encode(.motion(motion), lastAbsoluteEpoch: nil, currentEpoch: 8) else { return XCTFail("wheel") }
        XCTAssertEqual(le32(wheelOnly, 12) & 1, 0)
        XCTAssertEqual(Int32(bitPattern: le32(wheelOnly, 36)), 3)
        // PAN is rejected whole.
        var pan = InputMotion(); pan.pan = 1; pan.dx = 1
        XCTAssertEqual(InputEventEncoderV1.encode(.motion(pan), lastAbsoluteEpoch: nil, currentEpoch: nil), .skip(.pan))
        // A button DOWN without a position of the current epoch is skipped; with it the record carries that epoch.
        let down = InputRecord.usage(InputUsage(page: InputUsagePage.button, id: 1, down: true))
        XCTAssertEqual(InputEventEncoderV1.encode(down, lastAbsoluteEpoch: nil, currentEpoch: 7), .skip(.buttonWithoutPosition))
        XCTAssertEqual(InputEventEncoderV1.encode(down, lastAbsoluteEpoch: 6, currentEpoch: 7), .skip(.buttonWithoutPosition))
        guard case .record(let click, false) = InputEventEncoderV1.encode(down, lastAbsoluteEpoch: 7, currentEpoch: 7) else { return XCTFail("button") }
        XCTAssertEqual(le64(click, 16), 7)
        XCTAssertNil(InputEventEncoderV1.lastAbsoluteEpoch(afterAccepting: down, currentEpoch: 7, previous: 7), "a button DOWN consumes the position")
        XCTAssertEqual(InputEventEncoderV1.lastAbsoluteEpoch(afterAccepting: .motion({ var m = motion; m.wheel = 0; return m }()), currentEpoch: 7, previous: nil), 7)
    }

    /// The bytes of the record are checked against the files that the Rust side reads too (`protocols/control/fixtures/input_event_v1/`),
    /// not against constants of this encoder.
    func testEncoderMatchesTheSharedReferenceRecords() throws {
        var directory = URL(fileURLWithPath: #filePath)
        for _ in 0..<4 { directory.deleteLastPathComponent() } // Tests -> vmhost -> apps -> repository
        directory = directory.appendingPathComponent("protocols/control/fixtures/input_event_v1", isDirectory: true)
        var isDirectory: ObjCBool = false
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.path, isDirectory: &isDirectory) && isDirectory.boolValue, "missing \(directory.path)")
        func reference(_ name: String) throws -> [UInt8] {
            let text = try String(contentsOf: directory.appendingPathComponent(name + ".hex"), encoding: .utf8)
            let bytes = text.split(separator: "\n").filter { !$0.hasPrefix("#") }
                .flatMap { $0.split(whereSeparator: { $0 == " " || $0 == "\t" }) }.compactMap { UInt8($0, radix: 16) }
            XCTAssertEqual(bytes.count, 64, name)
            return bytes
        }
        func absolute(epoch: UInt64, x: UInt32, y: UInt32, wheel: Int32 = 0) -> InputRecord {
            var motion = InputMotion()
            motion.absValid = true; motion.modeChangeCount = epoch; motion.absX = x; motion.absY = y
            motion.absWidth = 1920; motion.absHeight = 1080; motion.wheel = wheel
            return .motion(motion)
        }
        var wheelOnly = InputMotion(); wheelOnly.wheel = 3
        var wheelBack = InputMotion(); wheelBack.wheel = -2
        let cases: [(String, InputRecord, UInt64?, UInt64?)] = [
            ("key-down-a", .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: true)), nil, nil),
            ("key-up-a", .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: false)), nil, nil),
            ("pointer-motion-absolute", absolute(epoch: 7, x: 100, y: 200), nil, 7),
            ("pointer-motion-absolute-max", absolute(epoch: 1 << 32, x: 32_767, y: 32_767), nil, 1 << 32),
            ("pointer-motion-wheel", .motion(wheelOnly), nil, nil),
            ("pointer-motion-wheel-negative", .motion(wheelBack), nil, nil),
            ("button-down-left", .usage(InputUsage(page: InputUsagePage.button, id: 1, down: true)), 7, 7),
            ("button-up-left", .usage(InputUsage(page: InputUsagePage.button, id: 1, down: false)), nil, 7),
            ("focus-lost", .focus(gained: false), nil, nil),
        ]
        for (name, record, lastAbsolute, current) in cases {
            guard case .record(let bytes, _) = InputEventEncoderV1.encode(record, lastAbsoluteEpoch: lastAbsolute, currentEpoch: current) else {
                return XCTFail("\(name): no record")
            }
            XCTAssertEqual(bytes, try reference(name), name)
        }
        let files = try FileManager.default.contentsOfDirectory(atPath: directory.path).filter { $0.hasSuffix(".hex") }
        XCTAssertEqual(files.count, cases.count, "every reference file is checked, no file is left over")
    }

    // MARK: input pipe

    func testInputPipeHeaderAtomicRecordsEagainAndEpipe() throws {
        let pipe = try ExecutorInputPipe()
        defer { pipe.closeReadEnd(); pipe.closeWriteEnd() }
        // The header is in the pipe before anything else, in one piece.
        var header = [UInt8](repeating: 0, count: 16)
        XCTAssertEqual(read(pipe.readFD, &header, 16), 16)
        XCTAssertEqual(header, ExecutorInputPipe.header())
        XCTAssertEqual(Array(header[0..<4]), Array("ODEI".utf8))
        XCTAssertEqual(header[4], 1); XCTAssertEqual(header[6], 64)
        // Records until the pipe is full: every write is whole or EAGAIN, never a part.
        var written = 0
        var record = [UInt8](repeating: 0, count: 64)
        while true {
            record[0] = UInt8(truncatingIfNeeded: written)
            let result = pipe.write(record: record)
            if result == .written { written += 1; continue }
            XCTAssertEqual(result, .wouldBlock)
            break
        }
        XCTAssertGreaterThan(written, 100)
        // What the reader sees is a whole number of records, in the order of the writes.
        var total = [UInt8]()
        let flags = fcntl(pipe.readFD, F_GETFL); _ = fcntl(pipe.readFD, F_SETFL, flags | O_NONBLOCK)
        var chunk = [UInt8](repeating: 0, count: 4096)
        while true {
            let count = read(pipe.readFD, &chunk, chunk.count)
            if count <= 0 { break }
            total += chunk[0..<count]
        }
        XCTAssertEqual(total.count, written * 64)
        for index in 0..<written { XCTAssertEqual(total[index * 64], UInt8(truncatingIfNeeded: index)) }
        // After the reading end is closed everywhere the write is `closed`, with no SIGPIPE for the process.
        pipe.closeReadEnd()
        XCTAssertEqual(pipe.write(record: record), .closed)
        XCTAssertTrue(pipe.isDead)
    }

    // MARK: frame memory

    /// The executor of the tests: writes the memory object by the protocol of EXECUTOR_CHANNELS_V1 3.2.
    private final class FakeExecutor {
        let fd: Int32
        let base: UnsafeMutableRawPointer
        let size: Int
        let stride: Int
        var generation: UInt64 = 0
        var current = 0
        var seq = [UInt64](repeating: 0, count: 2)

        init(reader: ExecutorFrameReader) throws {
            fd = reader.executorFD
            size = ExecutorFrameLayout.objectSize(capacity: reader.slotCapacity)
            stride = ExecutorFrameLayout.slotStride(capacity: reader.slotCapacity)
            let mapped = mmap(nil, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0)
            guard let mapped, mapped != UnsafeMutableRawPointer(bitPattern: -1) else { throw ExecutorChannelError.setup("mmap errno \(errno)") }
            base = mapped
        }
        deinit { munmap(base, size) }

        func put<T: FixedWidthInteger>(_ value: T, at offset: Int) { base.storeBytes(of: value.littleEndian, toByteOffset: offset, as: T.self) }

        /// A whole publication; `breakAfterPixels` leaves the slot odd (a writer that died or is still writing).
        func publish(epoch: UInt64, width: UInt32, height: UInt32, active: Bool = true, seed: UInt8 = 1, flags: UInt32? = nil, reserved: UInt8 = 0) {
            let slot = generation == 0 ? 0 : 1 - current
            let slotBase = ExecutorFrameLayout.slotOffset(slot, capacity: stride - ExecutorFrameLayout.page)
            seq[slot] += 1
            put(seq[slot], at: slotBase)
            if active {
                let bytes = Int(width) * 4 * Int(height)
                memset(base + slotBase + ExecutorFrameLayout.page, Int32(seed), bytes)
            }
            generation += 1
            put(generation, at: slotBase + 8)
            put(epoch, at: slotBase + 16)
            put(active ? width : 0, at: slotBase + 24)
            put(active ? height : 0, at: slotBase + 28)
            put(active ? width * 4 : 0, at: slotBase + 32)
            put(flags ?? (active ? 1 : 0), at: slotBase + 36)
            put(generation, at: slotBase + 40)
            if reserved != 0 { (base + slotBase + 48).storeBytes(of: reserved, as: UInt8.self) }
            seq[slot] += 1
            put(seq[slot], at: slotBase)
            put(UInt32(slot), at: 40)
            put(generation, at: 32)
            current = slot
        }

        func tearSlot(_ slot: Int, capacity: Int) {
            seq[slot] += 1
            put(seq[slot], at: ExecutorFrameLayout.slotOffset(slot, capacity: capacity))
        }
    }

    private let capacity = ExecutorFrameLayout.slotCapacity(width: 64, height: 32)

    func testFrameLayoutUsesThePageOfApple() {
        XCTAssertEqual(ExecutorFrameLayout.page, 16_384)
        XCTAssertEqual(ExecutorFrameLayout.slotStride(capacity: 32_768), 16_384 + 32_768)
        XCTAssertEqual(ExecutorFrameLayout.objectSize(capacity: 32_768), 16_384 + 2 * (16_384 + 32_768))
        XCTAssertEqual(ExecutorFrameLayout.maxSlotCapacity, 4096 * 2304 * 4)
        XCTAssertEqual(ExecutorFrameLayout.maxSlotCapacity % ExecutorFrameLayout.capacityGranule, 0)
        XCTAssertThrowsError(try ExecutorFrameReader(slotCapacity: 4096), "not a multiple of the page")
        XCTAssertThrowsError(try ExecutorFrameReader(slotCapacity: ExecutorFrameLayout.maxSlotCapacity + 16_384))
    }

    func testReaderSeesAPublicationWithTheMemoryOfTheExecutor() throws {
        let reader = try ExecutorFrameReader(slotCapacity: capacity)
        let executor = try FakeExecutor(reader: reader)
        XCTAssertEqual(reader.poll(), .none, "no publication yet")
        executor.publish(epoch: 1, width: 64, height: 32, seed: 0x11)
        guard case .slot(let slot, let index) = reader.poll() else { return XCTFail("slot") }
        XCTAssertEqual(slot.epoch, 1); XCTAssertEqual(slot.width, 64); XCTAssertEqual(slot.stride, 256); XCTAssertTrue(slot.active)
        var pixels = [UInt8](repeating: 0, count: 64 * 4 * 32)
        XCTAssertTrue(pixels.withUnsafeMutableBufferPointer { reader.copyPixels(slotIndex: index, slot: slot, into: $0.baseAddress!, length: $0.count) })
        XCTAssertTrue(pixels.allSatisfy { $0 == 0x11 })
        XCTAssertEqual(reader.poll(), .none, "the same generation is not offered twice")
        // The second publication goes to the other slot with the same epoch (the epoch moves with a mode change only).
        executor.publish(epoch: 1, width: 64, height: 32, seed: 0x22)
        guard case .slot(_, let second) = reader.poll() else { return XCTFail("second") }
        XCTAssertNotEqual(index, second)
        // A mode change with a higher epoch, then an inactive slot keeping it.
        executor.publish(epoch: 2, width: 32, height: 16)
        guard case .slot(let changed, _) = reader.poll() else { return XCTFail("mode") }
        XCTAssertEqual(changed.epoch, 2)
        executor.publish(epoch: 2, width: 0, height: 0, active: false)
        guard case .slot(let off, _) = reader.poll() else { return XCTFail("no signal") }
        XCTAssertFalse(off.active)
        XCTAssertEqual(off.epoch, 2)
    }

    func testReaderRefusesAnEpochThatGoesBackAndBrokenHeaders() throws {
        func fresh() throws -> (ExecutorFrameReader, FakeExecutor) {
            let reader = try ExecutorFrameReader(slotCapacity: capacity)
            return (reader, try FakeExecutor(reader: reader))
        }
        var (reader, executor) = try fresh()
        executor.publish(epoch: 5, width: 64, height: 32)
        guard case .slot = reader.poll() else { return XCTFail("slot") }
        executor.publish(epoch: 4, width: 64, height: 32)
        guard case .fault(let why) = reader.poll() else { return XCTFail("epoch must fault") }
        XCTAssertTrue(why.contains("epoch"), why)
        // A mode larger than the slot, an unknown flag, a non-zero reserved byte, an active slot with epoch 0.
        (reader, executor) = try fresh()
        executor.publish(epoch: 1, width: 64, height: 32, flags: 3)
        guard case .fault = reader.poll() else { return XCTFail("flags") }
        (reader, executor) = try fresh()
        executor.publish(epoch: 1, width: 64, height: 32, reserved: 9)
        guard case .fault(let reservedWhy) = reader.poll() else { return XCTFail("reserved") }
        XCTAssertTrue(reservedWhy.contains("reserved"), reservedWhy)
        (reader, executor) = try fresh()
        executor.publish(epoch: 0, width: 64, height: 32)
        guard case .fault = reader.poll() else { return XCTFail("epoch 0") }
        (reader, executor) = try fresh()
        executor.publish(epoch: 1, width: 128, height: 64) // 128 x 64 x 4 > the capacity of 64 x 32 x 4 rounded to a page
        guard case .fault = reader.poll() else { return XCTFail("larger than the slot") }
    }

    func testTornCopyIsDiscardedAndOddSeqIsRetriedThenGivenUp() throws {
        let reader = try ExecutorFrameReader(slotCapacity: capacity)
        let executor = try FakeExecutor(reader: reader)
        executor.publish(epoch: 1, width: 64, height: 32)
        guard case .slot(let slot, let index) = reader.poll() else { return XCTFail("slot") }
        // The writer touched the slot between the poll and the copy: the copy is not shown.
        executor.tearSlot(index, capacity: capacity)
        var pixels = [UInt8](repeating: 0, count: 64 * 4 * 32)
        XCTAssertFalse(pixels.withUnsafeMutableBufferPointer { reader.copyPixels(slotIndex: index, slot: slot, into: $0.baseAddress!, length: $0.count) })
        // The slot stays odd (a writer that is writing or died there): eight attempts, then the poll gives up without a fault.
        XCTAssertEqual(reader.poll(), .none)
        XCTAssertEqual(reader.retriesAbandoned, 1)
    }

    func testFramesOversizeCounterOfTheHeaderIsRead() throws {
        let reader = try ExecutorFrameReader(slotCapacity: capacity)
        let executor = try FakeExecutor(reader: reader)
        XCTAssertEqual(reader.framesOversize, 0)
        executor.put(UInt64(3), at: ExecutorFrameLayout.framesOversizeOffset)
        XCTAssertEqual(reader.framesOversize, 3)
        XCTAssertEqual(ExecutorFrameLayout.framesOversizeOffset, 48)
    }

    // MARK: the lines of the helper

    func testHelperProtocolParsing() throws {
        func object(_ text: String) -> [String: Any] { (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:] }
        XCTAssertEqual(WindowsHelperProtocol.event(object(#"{"event":"phase","phase":"installing","step":0,"attempt":2,"restarts":1}"#)),
                       .phase(phase: .installing, step: 0, attempt: 2, restarts: 1))
        XCTAssertEqual(WindowsHelperProtocol.event(object(#"{"event":"phase","phase":3,"step":"converting_media","attempt":1}"#)),
                       .phase(phase: .installing, step: 2, attempt: 1, restarts: 0))
        XCTAssertEqual(WindowsHelperProtocol.event(object(#"{"event":"progress","step":"reading_iso","completed":5,"total":10}"#)),
                       .progress(step: 1, completed: 5, total: 10))
        XCTAssertNil(WindowsHelperProtocol.event(object(#"{"event":"phase","phase":"nonsense"}"#)))
        XCTAssertNil(WindowsHelperProtocol.event(object(#"{"event":"unknown"}"#)))
        // A JSON boolean is not a number.
        XCTAssertNil(WindowsHelperProtocol.event(object(#"{"event":"phase","phase":true}"#)))
        guard case .result(let result)? = WindowsHelperProtocol.event(object(
            #"{"event":"result","ok":false,"phase":"prepared","exit_code":1,"error":{"code":"install_incomplete","check":"no_esp","message":"m"}}"#)) else { return XCTFail("result") }
        XCTAssertFalse(result.ok); XCTAssertEqual(result.errorCode, "install_incomplete"); XCTAssertEqual(result.errorCheck, "no_esp"); XCTAssertEqual(result.exitCode, 1)
        let status = WindowsHelperProtocol.status(object(
            #"{"event":"status","phase":"failed","mode":"unattended","attempt":3,"restarts":2,"failure":{"code":"budget_exhausted"}}"#))
        XCTAssertEqual(status?.phase, .failed); XCTAssertEqual(status?.attempt, 3); XCTAssertEqual(status?.mode, .unattended)
        XCTAssertEqual(status?.failureReason, InstallFailureReason(code: "budget_exhausted"))
        XCTAssertNil(WindowsHelperProtocol.status(object(#"{"event":"phase","phase":"failed"}"#)))
    }

    func testFramesOversizeMarkIsShownUntilTheNextAcceptedPublication() {
        var tracker = FramesOversizeTracker()
        XCTAssertFalse(tracker.screenModeUnsupported)
        tracker.observe(0)
        XCTAssertFalse(tracker.screenModeUnsupported)
        XCTAssertTrue(tracker.observe(1), "the counter grew")
        XCTAssertTrue(tracker.screenModeUnsupported, "a frame that did not fit: the mark")
        XCTAssertFalse(tracker.observe(1))
        XCTAssertTrue(tracker.screenModeUnsupported, "the mark stays while nothing was published")
        tracker.publicationAccepted()
        XCTAssertFalse(tracker.screenModeUnsupported, "the next publication clears the mark")
        tracker.observe(3)
        XCTAssertTrue(tracker.screenModeUnsupported, "a new growth sets it again")
        tracker.publicationAccepted()
        XCTAssertFalse(tracker.screenModeUnsupported)
    }

    // MARK: the process of the helper

    func testHelperProcessLinesExitCodeInheritedDescriptorAndTerminate() throws {
        // stdout lines and a malformed one, an inherited descriptor 9 that the child writes to, the exit code.
        var pipeFDs: [Int32] = [-1, -1]
        XCTAssertEqual(pipe(&pipeFDs), 0)
        defer { Darwin.close(pipeFDs[0]) }
        let script = #"echo '{"event":"phase","phase":"prepared","attempt":1}'; echo not-json; echo hello >&9; echo err >&2; exit 4"#
        let helper = try HelperProcess.spawn(executable: "/bin/sh", arguments: ["-c", script],
                                             inherit: [HelperProcess.Inherit(source: pipeFDs[1], target: 9)], watchdog: false)
        Darwin.close(pipeFDs[1])
        XCTAssertTrue(helper.waitForExit(timeout: 10))
        XCTAssertEqual(helper.exit, HelperProcess.Exit(code: 4, signal: 0))
        let events = helper.takeEvents()
        XCTAssertEqual(events.count, 1)
        XCTAssertEqual(events.first?["event"] as? String, "phase")
        XCTAssertEqual(helper.malformedLines, 1)
        XCTAssertTrue(helper.stderrTail.contains("err"))
        var buffer = [UInt8](repeating: 0, count: 16)
        XCTAssertEqual(read(pipeFDs[0], &buffer, 16), 6, "the child wrote to the inherited descriptor 9")
        // A descriptor that was not named is not inherited: descriptor 3 is closed in the child (CLOEXEC_DEFAULT).
        let probe = try HelperProcess.spawn(executable: "/bin/sh", arguments: ["-c", "if (echo x >&3) 2>/dev/null; then exit 7; else exit 0; fi"], inherit: [], watchdog: false)
        XCTAssertTrue(probe.waitForExit(timeout: 10))
        XCTAssertEqual(probe.exit?.code, 0, "no stray descriptor reaches the child")
        // SIGTERM is enough for a polite child; a child that ignores it is killed after the grace.
        let polite = try HelperProcess.spawn(executable: "/bin/sh", arguments: ["-c", "sleep 30"], inherit: [], watchdog: false)
        let end = polite.terminate(grace: 5)
        XCTAssertEqual(end.signal, SIGTERM)
        let stubborn = try HelperProcess.spawn(executable: "/bin/sh", arguments: ["-c", "trap '' TERM; while :; do sleep 1; done"], inherit: [], watchdog: false)
        Thread.sleep(forTimeInterval: 0.3)
        let killed = stubborn.terminate(grace: 0.3)
        XCTAssertEqual(killed.signal, SIGKILL)
    }
}

// MARK: Lifecycle against a fake helper

final class FakeProfileRunner: ProfileRunner {
    var calls: [String] = []
    func start(profile: UInt32, screens: Int) throws { calls.append("start") }
    func pause() throws { calls.append("pause"); throw ProfileUnsupportedError(operation: "fake") }
    func resume(reason: ControlV2Reason) throws { calls.append("resume"); throw ProfileUnsupportedError(operation: "fake") }
    func stop() throws { calls.append("stop") }
}

private final class FakeWindows: WindowsInstallControlling {
    var com1CompletionTest = false
    var status = WindowsInstallStatus(phase: .absent)
    /// What `status --boot-media` says about the target of a machine without a state.
    var pristine: Bool? = true
    /// No `start` in the answer (a helper that does not know `--boot-media`).
    var answersStart = true
    var statusError: Error?
    var statusCalls: [Bool?] = []
    var startedWith: [WindowsRunOptions] = []
    var prepareRequests: [WindowsPrepareRequest] = []
    var beginPrepareError: Error?
    /// The end of the prepare child, handed out by the first `pollPrepare` after `beginPrepare`.
    var prepareEnd: WindowsPrepareEnd?
    var prepareEvents: [WindowsHelperEvent] = []
    var preparing = false
    var finishResult = WindowsHelperResult(ok: true)
    var spawnFailure: Int32?
    var runActive = false
    /// The end of the run child, handed out by `pollRun`.
    var runExit: WindowsRunExit?
    var stopExit: WindowsRunExit?

    /// A copy of the table of `od_install::start::decide_start` (crates/od-install/src/start.rs) for the test; the crate is the original.
    /// nil is `TargetUnknown` (the state of the target is unknown where it decides): the fake's `status` then fails.
    static func decide(_ status: WindowsInstallStatus, bootMedia: Bool, pristine: Bool?) -> WindowsStartDecision? {
        switch (status.phase, status.mode ?? .unattended) {
        case (.absent, _):
            if !bootMedia || pristine == false { return WindowsStartDecision(action: .installed, dropBootMedia: bootMedia) }
            return pristine == nil ? nil : WindowsStartDecision(action: .notPrepared)
        case (.prepared, _):
            guard let pristine else { return nil }
            return pristine ? WindowsStartDecision(action: .install) : WindowsStartDecision(action: .notPrepared, aux0: UInt64(InstallPhase.prepared.rawValue))
        case (.installing, .manual): return WindowsStartDecision(action: .resumeInstall)
        case (.installing, _), (.failed, _): return WindowsStartDecision(action: .notPrepared, aux0: UInt64(status.phase.rawValue))
        case (.completed, _): return WindowsStartDecision(action: .installed, clearInstallDir: true, dropBootMedia: bootMedia)
        case (.preparing, _): return WindowsStartDecision(action: .notPrepared, aux0: UInt64(status.phase.rawValue))
        }
    }

    func queryStatus(bootMedia: Bool?) throws -> WindowsInstallStatus {
        statusCalls.append(bootMedia)
        if let statusError { throw statusError }
        var answer = status
        if let bootMedia, answersStart {
            guard let decision = Self.decide(status, bootMedia: bootMedia, pristine: pristine) else {
                throw WindowsHelperError.statusUnavailable("the state of the target is unknown")
            }
            answer.start = decision
            answer.targetPristine = pristine
        }
        return answer
    }
    func finishInstall() throws -> WindowsHelperResult { finishResult }
    func beginPrepare(_ request: WindowsPrepareRequest) throws {
        if let beginPrepareError { throw beginPrepareError }
        prepareRequests.append(request)
        preparing = true
    }
    var isPreparing: Bool { preparing }
    func pollPrepare() -> (events: [WindowsHelperEvent], end: WindowsPrepareEnd?) {
        guard preparing else { return ([], nil) }
        let events = prepareEvents
        prepareEvents = []
        let end = prepareEnd ?? WindowsPrepareEnd(result: WindowsHelperResult(ok: true, phase: "prepared", exitCode: 0, attempt: 1),
                                                  exit: HelperProcess.Exit(code: 0, signal: 0), stderrTail: "")
        preparing = false
        return (events, end)
    }
    func cancelPrepare() { preparing = false }
    func startRun(_ options: WindowsRunOptions) throws {
        if let code = spawnFailure { throw WindowsHelperError.spawnFailed("fake", code) }
        startedWith.append(options); runActive = true
    }
    var isRunActive: Bool { runActive }
    func pollRun() -> (events: [WindowsHelperEvent], exit: WindowsRunExit?) {
        guard runActive, let runExit else { return ([], nil) }
        return ([], runExit)
    }
    func stopRun() -> WindowsRunExit {
        runActive = false
        return stopExit ?? WindowsRunExit(exit: HelperProcess.Exit(code: 0, signal: 0), result: nil, stderrTail: "")
    }
}

final class WindowsLifecycleXCTests: XCTestCase {
    private func make(_ status: WindowsInstallStatus, bootMedia: UInt8 = 1, pristine: Bool? = true,
                      vcpuCount: UInt16 = 2, network: UInt8 = 0, natMAC: String? = nil,
                      dataDisks: [String] = []) throws -> (Lifecycle, FakeWindows, FakeProfileRunner) {
        let windows = FakeWindows()
        windows.status = status
        windows.pristine = pristine
        let runner = FakeProfileRunner()
        let lifecycle = Lifecycle(runner: runner, lockFailure: nil, hostMemoryBytes: 64 << 30, windows: windows, natMAC: natMAC)
        _ = try send(lifecycle, .hello, id: 0)
        let configure = ControlV2Configure(machineProfile: 128, memoryMiB: 4096, vcpuCount: vcpuCount, displayScreens: 1, network: network, bootMedia: bootMedia,
                                           disks: [.init(source: 1, format: 1, writable: 1, name: Array("system.raw".utf8))]
                                               + dataDisks.map { .init(source: 1, format: 1, writable: 1, name: Array($0.utf8)) })
        let output = try send(lifecycle, .configure(configure), id: 1)
        let responses = try output.frames.map { try ControlV2Response.parse($0) }
        XCTAssertTrue(responses.contains { if case .ack = $0 { return true } else { return false } }, "\(responses)")
        return (lifecycle, windows, runner)
    }

    private func send(_ lifecycle: Lifecycle, _ request: ControlV2Request, id: UInt32) throws -> LifecycleOutput {
        try lifecycle.handle(ControlV2Received(frame: ControlV2Frame(request: request, requestID: id), descriptor: nil))
    }

    private func firstError(_ output: LifecycleOutput) throws -> ControlV2ErrorReport? {
        for frame in output.frames { if case .error(let report) = try ControlV2Response.parse(frame) { return report } }
        return nil
    }

    /// INSTALL_MESSAGES.md 7 (contract 3): `GUEST_DELIVERY = 1` for profile 128 in every mode, whatever the state: the ACCEPT is sent once.
    func testGuestDeliveryIsOneForProfile128InEveryMode() throws {
        let cases: [(WindowsInstallStatus, UInt8, Bool?, String)] = [
            (WindowsInstallStatus(phase: .absent), 1, true, "a fresh bundle with a medium: no deferral"),
            (WindowsInstallStatus(phase: .absent), 0, true, "an installed system without a state"),
            (WindowsInstallStatus(phase: .prepared, mode: .unattended, attempt: 1), 1, true, "unattended: the records are discarded"),
            (WindowsInstallStatus(phase: .prepared, mode: .manual, attempt: 1), 1, true, "manual"),
            (WindowsInstallStatus(phase: .installing, mode: .manual, attempt: 1), 1, true, "manual installing"),
            (WindowsInstallStatus(phase: .failed, mode: .unattended, attempt: 1, failureReason: .hostStop), 1, true, "failed unattended"),
            (WindowsInstallStatus(phase: .completed, mode: .manual, attempt: 1, completionSource: "user"), 1, true, "completed"),
        ]
        for (status, media, expected, note) in cases {
            let (lifecycle, _, _) = try make(status, bootMedia: media)
            XCTAssertEqual(lifecycle.guestDelivery, expected, note)
        }
    }

    func testNATRequiresMACAndIsOnlyPassedForNetworkOne() throws {
        let status = WindowsInstallStatus(phase: .absent)
        let (missing, missingWindows, _) = try make(status, bootMedia: 0, network: 1)
        XCTAssertEqual(try firstError(try send(missing, .start(operationID: 0), id: 2))?.code, ControlV2ErrorCode.unsupported.rawValue)
        XCTAssertTrue(missingWindows.startedWith.isEmpty)
        let (enabled, enabledWindows, _) = try make(status, bootMedia: 0, network: 1, natMAC: "02ae1908d5ee")
        XCTAssertNil(try firstError(try send(enabled, .start(operationID: 0), id: 2)))
        XCTAssertEqual(enabledWindows.startedWith.first?.natMAC, "02ae1908d5ee")
        let (disabled, disabledWindows, _) = try make(status, bootMedia: 0, natMAC: "02ae1908d5ee")
        XCTAssertNil(try firstError(try send(disabled, .start(operationID: 0), id: 2)))
        XCTAssertNil(disabledWindows.startedWith.first?.natMAC)
    }

    func testStartPassesTheModeAndRefusesAMediumWithoutAPreparation() throws {
        let (fourCpu, fourCpuWindows, _) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0, vcpuCount: 4)
        XCTAssertNil(try firstError(try send(fourCpu, .start(operationID: 0), id: 2)))
        XCTAssertEqual(fourCpuWindows.startedWith.first?.vcpuCount, 4)

        // No state, `boot_media = 1`, an untouched target: never prepared.
        let (fresh, freshWindows, _) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 1)
        let refused = try send(fresh, .start(operationID: 0), id: 2)
        XCTAssertEqual(try firstError(refused)?.code, ControlV2ErrorCode.installNotPrepared.rawValue)
        XCTAssertTrue(freshWindows.startedWith.isEmpty)
        // A touched target (`boot_media` was not dropped by a client yet): the installed system runs, it is not an installation. The decision
        // is the helper's (`pristine` is the oracle's input, VMHost never looks at a disk).
        let (touched, touchedWindows, _) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 1, pristine: false)
        XCTAssertNil(try firstError(try send(touched, .start(operationID: 0), id: 2)))
        XCTAssertEqual(touchedWindows.startedWith.count, 1)
        XCTAssertNil(touchedWindows.startedWith[0].installMode)
        XCTAssertEqual(touchedWindows.statusCalls.last, .some(true), "START asks the helper with --boot-media 1")
        // The refusals of the table carry the helper's `aux0`: the phase number of an unattended `installing` or `failed`.
        for (status, aux) in [(WindowsInstallStatus(phase: .installing, mode: .unattended, attempt: 2), UInt64(3)),
                              (WindowsInstallStatus(phase: .failed, mode: .unattended, attempt: 2, failureReason: .hostStop), UInt64(5))] {
            let (lifecycle, windows, _) = try make(status)
            let report = try firstError(try send(lifecycle, .start(operationID: 0), id: 2))
            XCTAssertEqual(report?.code, ControlV2ErrorCode.installNotPrepared.rawValue)
            XCTAssertEqual(report?.aux0, aux)
            XCTAssertTrue(windows.startedWith.isEmpty)
        }
        // A manual `installing` is resumed.
        let (resumed, resumedWindows, _) = try make(WindowsInstallStatus(phase: .installing, mode: .manual, attempt: 2))
        XCTAssertNil(try firstError(try send(resumed, .start(operationID: 0), id: 2)))
        XCTAssertEqual(resumedWindows.startedWith.map(\.installMode), [.manual])
        // A prepared installation whose target is no longer pristine needs a new preparation (`aux0` = 2, the phase `prepared`); an unknown
        // state of the target is an error of `status` (`io_error`), and nothing runs.
        let (stale, staleWindows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: .manual, attempt: 1), pristine: false)
        let staleReport = try firstError(try send(stale, .start(operationID: 0), id: 2))
        XCTAssertEqual(staleReport?.code, ControlV2ErrorCode.installNotPrepared.rawValue)
        XCTAssertEqual(staleReport?.aux0, 2)
        XCTAssertTrue(staleWindows.startedWith.isEmpty)
        for status in [WindowsInstallStatus(phase: .prepared, mode: .manual, attempt: 1), WindowsInstallStatus(phase: .absent)] {
            let (unknown, unknownWindows, _) = try make(status, bootMedia: 1, pristine: nil)
            XCTAssertEqual(try firstError(try send(unknown, .start(operationID: 0), id: 2))?.code, ControlV2ErrorCode.ioError.rawValue, "\(status.phase)")
            XCTAssertTrue(unknownWindows.startedWith.isEmpty)
        }
        // A helper that gives no decision is not a state of the machine.
        let (silent, silentWindows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: .manual, attempt: 1))
        silentWindows.answersStart = false
        XCTAssertEqual(try firstError(try send(silent, .start(operationID: 0), id: 2))?.code, ControlV2ErrorCode.ioError.rawValue)
        XCTAssertTrue(silentWindows.startedWith.isEmpty)
        for mode in [InstallMode.manual, .unattended] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: mode, attempt: 1))
            let output = try send(lifecycle, .start(operationID: 0), id: 2)
            XCTAssertNil(try firstError(output), "\(mode)")
            XCTAssertEqual(windows.startedWith.map(\.installMode), [mode])
            XCTAssertEqual(lifecycle.state, .running)
        }
        // The installed system: no state and no medium: a run that is not an installation.
        let (installed, installedWindows, _) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0)
        XCTAssertNil(try firstError(try send(installed, .start(operationID: 0), id: 2)))
        XCTAssertEqual(installedWindows.startedWith.count, 1)
        XCTAssertNil(installedWindows.startedWith[0].installMode)
    }

    func testStartThatFailsToSpawnIsIoErrorWithoutAPhaseFrameAndTheStateStaysPrepared() throws {
        for mode in [InstallMode.manual, .unattended] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: mode, attempt: 1))
            windows.spawnFailure = 2
            let output = try send(lifecycle, .start(operationID: 0), id: 2)
            let kinds = try output.frames.map { try ControlV2Response.parse($0) }
            let phases = kinds.filter { if case .installPhase = $0 { return true } else { return false } }
            XCTAssertTrue(phases.isEmpty, "no INSTALL_PHASE after a failed start (\(mode))")
            let report = try firstError(output)
            XCTAssertEqual(report?.code, ControlV2ErrorCode.ioError.rawValue, "\(mode)")
            XCTAssertEqual(report?.aux0, 2, "errno in aux0")
            XCTAssertEqual(lifecycle.state, .stopped)
            // The next START works once the executor starts.
            windows.spawnFailure = nil
            XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 3)), "\(mode)")
        }
    }

    /// Requests of one connection must not skip an id: the next id per lifecycle (ids 0, 1, 2 are HELLO, CONFIGURE, ATTACH).
    private var keptLifecycles: [Lifecycle] = []
    private var nextRequestID: [ObjectIdentifier: UInt32] = [:]

    private func attachISO(_ lifecycle: Lifecycle) throws {
        let isoPath = NSTemporaryDirectory() + "od-iso-\(UUID().uuidString)"
        FileManager.default.createFile(atPath: isoPath, contents: Data(count: 4096))
        defer { try? FileManager.default.removeItem(atPath: isoPath) }
        let iso = open(isoPath, O_RDONLY | O_CLOEXEC)
        let attach = try lifecycle.handle(ControlV2Received(
            frame: ControlV2Frame(request: .attachResource(ControlV2Attach(role: 1, index: 0)), requestID: 2), descriptor: iso))
        XCTAssertNil(try firstError(attach), "the medium is attached")
    }

    private func responses(_ output: LifecycleOutput) throws -> [ControlV2Response] { try output.frames.map { try ControlV2Response.parse($0) } }

    /// Runs one `PREPARE_INSTALL` against the fake helper to its end; the frames of the request and of the service pass.
    private func prepare(_ windows: FakeWindows, _ lifecycle: Lifecycle, manual: Bool = true, confirmed: Bool = false) throws -> [ControlV2Response] {
        var request = manual ? ControlV2PrepareInstall.manualWithoutAccount()
            : ControlV2PrepareInstall(user: Array("od8".utf8), password: ControlV2Secret(bytes: Array("pw".utf8)))
        if confirmed { request = request.confirmingDiscard() }
        keptLifecycles.append(lifecycle) // the key is the object's address: keep it unique
        let id = 3 + (nextRequestID[ObjectIdentifier(lifecycle), default: 0])
        nextRequestID[ObjectIdentifier(lifecycle)] = id - 2
        let first = try send(lifecycle, .prepareInstall(request), id: id)
        var all = try responses(first)
        if windows.preparing { all += try responses(lifecycle.serviceWindows()) }
        return all
    }

    private func error(of list: [ControlV2Response]) -> ControlV2ErrorReport? {
        for item in list { if case .error(let report) = item { return report } }
        return nil
    }

    private func phases(of list: [ControlV2Response]) -> [ControlV2InstallPhase] {
        list.compactMap { if case .installPhase(let phase) = $0 { return phase } else { return nil } }
    }

    private func existsEnd(phase: InstallPhase?) -> WindowsPrepareEnd {
        WindowsPrepareEnd(result: WindowsHelperResult(ok: false, phase: phase == .completed ? "completed" : nil, exitCode: 1, errorCode: "install_exists", errorPhase: phase),
                          exit: HelperProcess.Exit(code: 1, signal: 0), stderrTail: "")
    }

    /// INSTALL_MESSAGES.md 2 and 5: the confirmation `discard_target` is the helper's check. VMHost forwards the bit as `--discard-target` and
    /// shows the phase of the helper's `install_exists` in `aux0`; it asks for no state of its own first.
    func testDiscardTargetIsForwardedAndTheAnswerOfTheHelperIsShown() throws {
        for (phase, aux) in [(InstallPhase.installing, UInt64(3)), (.failed, UInt64(5))] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: phase, mode: phase == .failed ? .unattended : .manual, attempt: 2, failureReason: phase == .failed ? .hostStop : nil))
            try attachISO(lifecycle)
            windows.statusCalls = []
            windows.prepareEnd = existsEnd(phase: phase)
            let refused = try prepare(windows, lifecycle)
            XCTAssertEqual(error(of: refused)?.code, ControlV2ErrorCode.installExists.rawValue)
            XCTAssertEqual(error(of: refused)?.aux0, aux)
            XCTAssertEqual(windows.prepareRequests.map(\.discardTarget), [false])
            XCTAssertTrue(windows.statusCalls.isEmpty, "no pre-check of the state in VMHost")
            windows.prepareEnd = nil
            let accepted = try prepare(windows, lifecycle, confirmed: true)
            XCTAssertNil(error(of: accepted))
            XCTAssertEqual(windows.prepareRequests.map(\.discardTarget), [false, true])
        }
    }

    /// CONTROL_PROTOCOL_V2 12.3: an EOF in `stopped` is 0 between frames and 5 while a PREPARE_INSTALL is in flight.
    func testEndOfStreamWithAPreparationInFlightIsTransportLost() throws {
        let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        XCTAssertEqual(lifecycle.statusOnEndOfStream(), VMHostExitStatus.ok)
        let output = try send(lifecycle, .prepareInstall(ControlV2PrepareInstall.manualWithoutAccount()), id: 3)
        XCTAssertTrue(output.frames.isEmpty, "the preparation runs")
        XCTAssertTrue(windows.preparing)
        XCTAssertEqual(lifecycle.state, .stopped)
        XCTAssertEqual(lifecycle.statusOnEndOfStream(), VMHostExitStatus.transportLost)
    }

    /// A3: a preparation that finds the markers (the state passes to `completed` during it): `INSTALL_PHASE(completed)` first, then the error.
    /// `test_source` follows the recorded source, not the opt-in flag alone (confirming review item 3).
    func testInstallExistsOfACompletedInstallationSendsThePhaseFirst() throws {
        for (source, com1Flag, expectTest) in [("payload_marker", true, false), ("com1_marker", true, true), ("com1_marker", false, false)] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .installing, mode: .unattended, attempt: 4))
            windows.com1CompletionTest = com1Flag
            try attachISO(lifecycle)
            // The helper proves the completion during `prepare`: the state is `completed` when the service asks.
            windows.status = WindowsInstallStatus(phase: .completed, mode: .unattended, attempt: 4, completionSource: source)
            windows.prepareEnd = existsEnd(phase: .completed)
            let list = try prepare(windows, lifecycle, manual: false, confirmed: true)
            guard case .installPhase(let phase) = list.first(where: { if case .installPhase = $0 { return true } else { return false } }) else { return XCTFail("no phase: \(list)") }
            XCTAssertEqual(phase.installPhase, .completed)
            XCTAssertEqual(phase.attempt, 4)
            XCTAssertEqual(phase.flags & ControlV2InstallPhase.flagTestSource != 0, expectTest, "\(source), com1 opt-in \(com1Flag)")
            let kinds = list.compactMap { item -> String? in
                switch item { case .installPhase: return "phase"; case .error: return "error"; default: return nil }
            }
            XCTAssertEqual(kinds, ["phase", "error"], "the phase comes before the error")
            XCTAssertEqual(error(of: list)?.aux0, 4)
            XCTAssertEqual(lifecycle.knownInstall?.phase, .completed)
        }
    }

    /// A PREPARE_INSTALL of an installation that the client already knows as `completed` (the snapshot of CONFIGURE) is `install_exists` with
    /// `aux0 = 4` and no INSTALL_PHASE: nothing changed, the phase is not repeated (confirming review item 2).
    func testPrepareOfAnAlreadyCompletedInstallationRepeatsNoPhase() throws {
        let completed = WindowsInstallStatus(phase: .completed, mode: .unattended, attempt: 4, completionSource: "payload_marker")
        for confirmed in [false, true] {
            let (lifecycle, windows, _) = try make(completed)
            try attachISO(lifecycle)
            windows.prepareEnd = existsEnd(phase: .completed)
            let list = try prepare(windows, lifecycle, manual: false, confirmed: confirmed)
            XCTAssertTrue(phases(of: list).isEmpty, "no INSTALL_PHASE without a transition: \(list)")
            XCTAssertEqual(error(of: list)?.code, ControlV2ErrorCode.installExists.rawValue)
            XCTAssertEqual(error(of: list)?.aux0, 4)
        }
    }

    /// The end of an unattended run: `test_source` only when the recorded source is the COM1 marker.
    func testCompletionAtTheEndOfARunCarriesTestSourceOnlyForTheCom1Marker() throws {
        for (source, expectTest) in [("payload_marker", false), ("com1_marker", true)] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: .unattended, attempt: 5))
            windows.com1CompletionTest = true
            XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
            windows.status = WindowsInstallStatus(phase: .completed, mode: .unattended, attempt: 5, completionSource: source)
            windows.runExit = WindowsRunExit(exit: HelperProcess.Exit(code: 0, signal: 0),
                                             result: WindowsHelperResult(ok: true, phase: "completed", exitCode: 0), stderrTail: "")
            let list = try responses(lifecycle.serviceWindows())
            guard case .installPhase(let phase)? = list.first(where: { if case .installPhase = $0 { return true } else { return false } }) else { return XCTFail("no phase") }
            XCTAssertEqual(phase.installPhase, .completed)
            XCTAssertEqual(phase.flags & ControlV2InstallPhase.flagTestSource != 0, expectTest, source)
        }
    }

    /// A5: the attempt of `prepared` is the helper's (the result line, else `status`); a phase with attempt 0 is never sent.
    func testPreparedPhaseTakesItsAttemptFromTheHelperAndNeverSendsZero() throws {
        let ok = { (attempt: UInt32?) in WindowsPrepareEnd(result: WindowsHelperResult(ok: true, phase: "prepared", exitCode: 0, attempt: attempt),
                                                           exit: HelperProcess.Exit(code: 0, signal: 0), stderrTail: "") }
        // From the result line.
        var (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        windows.prepareEnd = ok(7)
        XCTAssertEqual(phases(of: try prepare(windows, lifecycle)).map(\.attempt), [7])
        // The result has none, the phase lines had none: `status` has it.
        (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        windows.status = WindowsInstallStatus(phase: .prepared, mode: .manual, attempt: 3)
        windows.prepareEnd = ok(nil)
        XCTAssertEqual(phases(of: try prepare(windows, lifecycle)).map(\.attempt), [3])
        // Nobody knows the attempt: no phase, the ACK still goes out.
        (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        windows.prepareEnd = ok(nil)
        let silent = try prepare(windows, lifecycle)
        XCTAssertTrue(phases(of: silent).isEmpty)
        XCTAssertTrue(silent.contains { if case .ack = $0 { return true } else { return false } })
    }

    /// A6: every failure to begin is `io_error` (the errno in `aux0`); `insufficient_space` carries the numbers of the helper.
    func testPrepareErrorsIoErrorAndInsufficientSpaceNumbers() throws {
        var (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        windows.beginPrepareError = WindowsHelperError.alreadyRunning
        var list = try prepare(windows, lifecycle)
        XCTAssertEqual(error(of: list)?.code, ControlV2ErrorCode.ioError.rawValue)
        windows.beginPrepareError = WindowsHelperError.spawnFailed("pipe", 24)
        list = try prepare(windows, lifecycle)
        XCTAssertEqual(error(of: list)?.code, ControlV2ErrorCode.ioError.rawValue)
        XCTAssertEqual(error(of: list)?.aux0, 24)
        (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent))
        try attachISO(lifecycle)
        windows.prepareEnd = WindowsPrepareEnd(
            result: WindowsHelperResult(ok: false, exitCode: 1, errorCode: "insufficient_space", errorRequired: 9 << 30, errorAvailable: 1 << 30),
            exit: HelperProcess.Exit(code: 1, signal: 0), stderrTail: "")
        list = try prepare(windows, lifecycle)
        let report = error(of: list)
        XCTAssertEqual(report?.code, ControlV2ErrorCode.insufficientSpace.rawValue)
        XCTAssertEqual(report?.aux0, 9 << 30)
        XCTAssertEqual(report?.aux1, 1 << 30)
    }

    /// A6: a `status` that does not answer after CONFIGURE refuses the CONFIGURE with `io_error`; the client may repeat it.
    func testConfigureIsRefusedWhenStatusDoesNotAnswer() throws {
        let windows = FakeWindows()
        windows.statusError = WindowsHelperError.statusUnavailable("timeout")
        let lifecycle = Lifecycle(runner: FakeProfileRunner(), lockFailure: nil, hostMemoryBytes: 64 << 30, windows: windows)
        _ = try send(lifecycle, .hello, id: 0)
        let configure = ControlV2Configure(machineProfile: 128, memoryMiB: 4096, vcpuCount: 2, displayScreens: 1, bootMedia: 1,
                                           disks: [.init(source: 1, format: 1, writable: 1, name: Array("system.raw".utf8))])
        let refused = try send(lifecycle, .configure(configure), id: 1)
        XCTAssertEqual(try firstError(refused)?.code, ControlV2ErrorCode.ioError.rawValue)
        XCTAssertNil(lifecycle.configuration, "the machine is not configured")
        windows.statusError = nil
        let again = try send(lifecycle, .configure(configure), id: 2)
        XCTAssertNil(try firstError(again))
        XCTAssertEqual(try responses(again).compactMap { if case .installPhase(let p) = $0 { return p } else { return nil } }.count, 1, "the snapshot")
    }

    /// A4 and the order of events at the death of an unattended executor: INSTALL_PHASE first, then STATE_CHANGED; `marker_invalid` is a
    /// `guest_shutdown`, any other failure a `host_failure`.
    func testUnattendedDeathOrdersThePhaseBeforeTheStateAndMapsMarkerInvalid() throws {
        for (code, expectedReason, expectedPhaseReason) in [("marker_invalid", ControlV2Reason.guestShutdown, InstallFailureReason.markerInvalid),
                                                            ("budget_exhausted", .hostFailure, .budgetExhausted)] {
            let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .prepared, mode: .unattended, attempt: 5))
            XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
            windows.runExit = WindowsRunExit(
                exit: HelperProcess.Exit(code: 1, signal: 0),
                result: WindowsHelperResult(ok: false, phase: "failed", exitCode: 1, errorCode: code), stderrTail: "")
            let list = try responses(lifecycle.serviceWindows())
            let kinds = list.compactMap { item -> String? in
                switch item { case .installPhase: return "phase"; case .stateChanged: return "state"; default: return nil }
            }
            XCTAssertEqual(kinds, ["phase", "state"], code)
            guard case .installPhase(let phase)? = list.first(where: { if case .installPhase = $0 { return true } else { return false } }) else { return XCTFail("phase") }
            XCTAssertEqual(phase.installPhase, .failed)
            XCTAssertEqual(phase.failureReason, expectedPhaseReason)
            XCTAssertEqual(phase.attempt, 5)
            guard case .stateChanged(let change)? = list.first(where: { if case .stateChanged = $0 { return true } else { return false } }) else { return XCTFail("state") }
            XCTAssertEqual(change.reason, expectedReason.rawValue, code)
            XCTAssertEqual(lifecycle.state, .stopped)
        }
    }

    /// An `install_incomplete` of `finish` with a check that VMHost does not know is `io_error`, not `aux0 = 0`.
    func testFinishWithAnUnknownCheckIsIoError() throws {
        let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .installing, mode: .manual, attempt: 1))
        windows.finishResult = WindowsHelperResult(ok: false, exitCode: 1, errorCode: "install_incomplete", errorCheck: "no_such_check")
        let output = try send(lifecycle, .finishInstall, id: 2)
        XCTAssertEqual(try firstError(output)?.code, ControlV2ErrorCode.ioError.rawValue)
        windows.finishResult = WindowsHelperResult(ok: false, exitCode: 1, errorCode: "install_incomplete", errorCheck: "no_bcd")
        let known = try firstError(try send(lifecycle, .finishInstall, id: 3))
        XCTAssertEqual(known?.code, ControlV2ErrorCode.installIncomplete.rawValue)
        XCTAssertEqual(known?.aux0, 5)
    }

    func testConfiguredDataDisksReachEachInstalledRun() throws {
        let names = ["data-one.raw", "data-two.raw"]
        let (lifecycle, windows, _) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0, dataDisks: names)
        XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
        XCTAssertNil(try firstError(try send(lifecycle, .stop(operationID: 0), id: 3)))
        XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 4)))
        XCTAssertEqual(windows.startedWith.map(\.dataDisks), [names, names])
    }

    func testStopReportsNVMeFlushFailureAfterCleanup() throws {
        let (lifecycle, windows, runner) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0)
        XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
        windows.stopExit = WindowsRunExit(exit: HelperProcess.Exit(code: 1, signal: 0),
                                         result: WindowsHelperResult(ok: false, exitCode: 1, outcome: "nvme_flush_failed", errorCode: "nvme_flush"),
                                         stderrTail: "")
        let output = try send(lifecycle, .stop(operationID: 0), id: 3)
        let list = try responses(output)
        guard list.count == 2, case .stateChanged(let change) = list[0], case .error(let report) = list[1] else {
            return XCTFail("state then error: \(list)")
        }
        XCTAssertEqual(change.to, ControlV2State.failed.rawValue)
        XCTAssertEqual(change.reason, ControlV2Reason.hostFailure.rawValue)
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostFailure.rawValue)
        XCTAssertEqual(report.flags & ControlV2ErrorReport.flagFatal, ControlV2ErrorReport.flagFatal)
        XCTAssertEqual(output.exitStatus, VMHostExitStatus.failed)
        XCTAssertEqual(lifecycle.state, .failed)
        XCTAssertFalse(windows.runActive)
        XCTAssertTrue(runner.calls.contains("stop"))
    }

    func testSpontaneousNVMeFlushFailureIsFatal() throws {
        let (lifecycle, windows, runner) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0)
        XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
        windows.runExit = WindowsRunExit(exit: HelperProcess.Exit(code: 1, signal: 0),
                                        result: WindowsHelperResult(ok: false, exitCode: 1, errorCode: "nvme_flush"), stderrTail: "")
        let output = lifecycle.serviceWindows()
        let list = try responses(output)
        guard list.count == 2, case .stateChanged(let change) = list[0], case .error(let report) = list[1] else {
            return XCTFail("state then error: \(list)")
        }
        XCTAssertEqual(change.reason, ControlV2Reason.hostFailure.rawValue)
        XCTAssertEqual(report.code, ControlV2ErrorCode.hostFailure.rawValue)
        XCTAssertEqual(output.exitStatus, VMHostExitStatus.failed)
        XCTAssertEqual(lifecycle.state, .failed)
        XCTAssertFalse(windows.runActive)
        XCTAssertTrue(runner.calls.contains("stop"))
    }

    func testPauseResumeAndShutdownAreRefusedForProfile128() throws {
        let (lifecycle, _, runner) = try make(WindowsInstallStatus(phase: .absent), bootMedia: 0)
        XCTAssertNil(try firstError(try send(lifecycle, .start(operationID: 0), id: 2)))
        // INSTALL_MESSAGES 6: PAUSE is `unsupported`, SHUTDOWN is `unsupported_no_agent` (no agent in the guest).
        let expected: [(ControlV2Request, ControlV2ErrorCode)] = [
            (.pause(reason: ControlV2Reason.user.rawValue), .unsupported), (.shutdown(operationID: 0), .unsupportedNoAgent),
        ]
        for (index, item) in expected.enumerated() {
            let output = try send(lifecycle, item.0, id: UInt32(3 + index))
            XCTAssertEqual(try firstError(output)?.code, item.1.rawValue, "\(item.0)")
            XCTAssertEqual(lifecycle.state, .running)
        }
        XCTAssertEqual(runner.calls.filter { $0 == "pause" }.count, 1, "the runner was asked and refused")
        let stop = try send(lifecycle, .stop(operationID: 0), id: 5)
        XCTAssertNil(try firstError(stop))
        XCTAssertEqual(lifecycle.state, .stopped)
    }
}
