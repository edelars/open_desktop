import Darwin
import Foundation
import ODHostABI
import ODShared
import XCTest
@testable import od_vmhost

#if S11_27_STOP_FIXTURE
@_silgen_name("od_s11_27_fixture_install") private func fixtureInstall() -> UInt32
@_silgen_name("od_s11_27_fixture_wait") private func fixtureWait() -> UInt32
@_silgen_name("od_s11_27_fixture_release") private func fixtureRelease()
#endif
final class ControlV3ToolsTransferTests: XCTestCase {
    #if S11_27_STOP_FIXTURE
    func testInFlightStop() throws { try readyScenario("transferInFlight") }
    func testInFlightEOF() throws { try readyScenario("transferInFlightEOF") }
    #endif
    func testPreparationFailureMapping() {
        let cases: [(Error, UInt32?)] = [
            (ToolsCatalog.Failure.trustUnavailable, 16), (ToolsCatalog.Failure.invalid, 17),
            (ToolsCatalog.Failure.pinMismatch, 17), (ToolsCatalog.Failure.invalidImage, 19),
            (ToolsBundleVerifier.Failure.security(-1), 17), (ToolsBundleVerifier.Failure.layout, 17),
            (ToolsBundleVerifier.Failure.invalidCatalog, 17), (ToolsBundleVerifier.Failure.io, 20),
            (ToolsBundleVerifier.Failure.releaseUnavailable, 18),
            (PreparedToolsMediaOwner.Failure.prepare(2), 20), (PreparedToolsMediaOwner.Failure.prepare(8), 19),
            (PreparedToolsMediaOwner.Failure.prepare(9), nil), (PreparedToolsMediaOwner.Failure.prepare(11), 25),
        ]
        for (error, expected) in cases { XCTAssertEqual(ControlV3Host.preparationFailureCode(error), expected) }
    }
    func testReadyTransfersRealTokenAndStartReplayKeepsGeneration() throws { try readyScenario("transfer") }
    func testRunningEOFWaitsForQuantumResult() throws { try readyScenario("transferEOF") }
    func testReadyCancelReleasesRealToken() throws { try readyScenario("cancel") }
    func testReadyEOFReleasesRealToken() throws { try readyScenario("eof") }
    func testAllowedStartRefusalConsumesRealToken() throws { try readyScenario("refusal") }
    func testSafeCreateRefusalReleasesRealToken() throws { try readyScenario("createRefusal") }
    func testCancelReleasesLateRealToken() throws { try readyScenario("lateCancel") }
    func testStopReleasesLateRealToken() throws { try readyScenario("lateStop") }
    func testEOFReleasesLateRealToken() throws { try readyScenario("lateEOF") }
    func testStopAfterLateSafeCaptureError() throws { try readyScenario("lateStopSafe") }
    func testStopAfterLateFatalCaptureError() throws { try readyScenario("lateStopFatal") }
    func testEOFAfterLateSafeCaptureError() throws { try readyScenario("lateEOFSafe") }
    func testEOFAfterLateFatalCaptureError() throws { try readyScenario("lateEOFFatal") }

    private func readyScenario(_ scenario: String) throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let bundle = temp.appendingPathComponent("machine.odvm")
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        func run(_ arguments: [String]) throws {
            let process = Process(); process.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
            process.arguments = arguments; try process.run(); process.waitUntilExit()
            XCTAssertEqual(process.terminationStatus, 0)
        }
        let generator = root.appendingPathComponent("tools/build/test_tools_media_abi.py").path
        try run(["-c", "import importlib.util,pathlib,sys; s=importlib.util.spec_from_file_location('fixture',sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.make_fixture(pathlib.Path(sys.argv[2]))", generator, temp.path])
        let firmwareURL = temp.appendingPathComponent("firmware.bin")
        try run([root.appendingPathComponent("tools/build/build_firmware.py").path, "--smoke", "--out", firmwareURL.path])
        var firmware = [UInt8](try Data(contentsOf: firmwareURL))
        #if S11_27_STOP_FIXTURE
        let inFlight = scenario.hasPrefix("transferInFlight")
        if inFlight {
            try run(["-c", "import struct,zlib,sys; b=bytearray(4194304); b[:8]=b'ODFWIMG1'; struct.pack_into('<IIQQQHH',b,8,1,64,len(b),0x200000,64,1,17); b[64:67]=bytes([0xfa,0x90,0xf4]); struct.pack_into('<I',b,48,zlib.crc32(b)); open(sys.argv[1],'wb').write(b)", firmwareURL.path])
            firmware = [UInt8](try Data(contentsOf: firmwareURL))
        }
        defer { if inFlight { fixtureRelease() } }
        #else
        let inFlight = false
        #endif
        let metadataBytes = try Data(contentsOf: temp.appendingPathComponent("metadata"))
        var metadata = od_tools_media_metadata_v1()
        XCTAssertEqual(metadataBytes.count, MemoryLayout.size(ofValue: metadata))
        _ = withUnsafeMutableBytes(of: &metadata) { metadataBytes.copyBytes(to: $0) }
        var captured: UInt64 = 0
        let entered = DispatchSemaphore(value: 0), unblock = DispatchSemaphore(value: 0)
        let cleanupWaiting = DispatchSemaphore(value: 0)
        let allowQuantumResult = DispatchSemaphore(value: 0), stopCalled = DispatchSemaphore(value: 0)
        let quantumReturned = DispatchSemaphore(value: 0), hostFinished = DispatchSemaphore(value: 0)
        let eventsLock = NSLock()
        var events: [(String, UInt32)] = []
        var createResult: (UInt32, UInt64, UInt64)?
        defer { unblock.signal(); allowQuantumResult.signal() }
        let owner = PreparedToolsMediaOwner(testCapture: { _ in
            if scenario.hasSuffix("Safe") || scenario.hasSuffix("Fatal") {
                entered.signal(); unblock.wait()
                throw PreparedToolsMediaOwner.Failure.prepare(scenario.hasSuffix("Fatal") ? 9 : 2)
            }
            let fd = open(temp.appendingPathComponent("tools.raw").path, O_RDONLY)
            guard fd >= 0 else { throw NSError(domain: "fixture", code: 1) }
            defer { close(fd) }
            var token: UInt64 = 0
            let status = od_tools_media_prepare_v1(fd, &metadata, &token)
            guard status == 0 else { throw NSError(domain: "fixture", code: Int(status)) }
            captured = token
            if scenario.hasPrefix("late") { entered.signal(); unblock.wait() }
            return token
        })
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { close(fds[0]); close(fds[1]) }
        var timeout = timeval(tv_sec: 20, tv_usec: 0)
        setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        let host = ControlV3Host(testFD: fds[0], bundle: bundle.path, tools: owner, firmware: {
            #if S11_27_STOP_FIXTURE
            if inFlight { XCTAssertEqual(fixtureInstall(), 0) }
            #endif
            return scenario == "createRefusal" ? [UInt8](repeating: 0, count: firmware.count) : firmware
        }, abiObserver: { name, status in
            if scenario.hasPrefix("transfer") {
                eventsLock.lock(); events.append((name, status)); eventsLock.unlock()
            }
            if scenario.hasPrefix("transfer") && name == "quantum" && !inFlight { quantumReturned.signal(); allowQuantumResult.wait() }
            if scenario.hasPrefix("transfer") && name == "stop" { stopCalled.signal() }
        }, beforePreparationWait: { cleanupWaiting.signal() }, afterCreate: { status, media, handle in
            eventsLock.lock(); createResult = (status, media, handle); eventsLock.unlock()
        }, quantumResult: { status, result in
            if inFlight {
                XCTAssertEqual(status, 0); XCTAssertEqual(result.outcome, 2)
                XCTAssertEqual(result.instructions_retired, 2); XCTAssertEqual(result.virtual_ns, 2)
            }
        })
        let finished = expectation(description: "host stopped")
        DispatchQueue.global().async { XCTAssertEqual(host.serve(), scenario == "eof" || scenario == "transferEOF" || scenario == "transferInFlightEOF" || scenario.hasPrefix("lateEOF") || scenario.hasSuffix("Fatal") ? 6 : 0); hostFinished.signal(); finished.fulfill() }
        func send(_ frames: [ControlV3.Frame]) throws {
            let bytes = frames.flatMap { $0.encoded() }
            XCTAssertEqual(bytes.withUnsafeBytes { Darwin.send(fds[1], $0.baseAddress, $0.count, 0) }, bytes.count)
        }
        func exact(_ size: Int) throws -> [UInt8] {
            var bytes = [UInt8](repeating: 0, count: size), offset = 0
            while offset < size {
                let n = bytes.withUnsafeMutableBytes { Darwin.recv(fds[1], $0.baseAddress!.advanced(by: offset), size - offset, 0) }
                guard n > 0 else { throw NSError(domain: "socket", code: Int(errno)) }
                offset += n
            }
            return bytes
        }
        func receive() throws -> ControlV3.Message {
            let header = try exact(16)
            let size = Int(UInt32(header[12]) | UInt32(header[13]) << 8 | UInt32(header[14]) << 16 | UInt32(header[15]) << 24)
            return try ControlV3.parse(header + exact(size), direction: .towardController).message()
        }
        try send([ControlV3.Message.hello(profile: 64, required: 3, optional: 0, productVersion: 65536, mediaVersion: 65536).frame(requestID: 0)])
        guard case .ready = try receive() else { return XCTFail("READY") }
        try send([ControlV3.Message.configure(ControlV2Configure(machineProfile: 64, memoryMiB: 256), rtc: 0).frame(requestID: 1)])
        guard case .ack = try receive() else { return XCTFail("CONFIGURE") }
        try send([ControlV3.Message.prepare(config: 1, release: Array("1.0".utf8)).frame(requestID: 2)])
        guard case .ack(_, _, _, _, 1) = try receive(), case .toolsStatus(_, 1, 2, 1, 0) = try receive() else { return XCTFail("PREPARE") }
        if scenario.hasPrefix("lateStop") || scenario.hasPrefix("lateEOF") {
            XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
            if scenario.hasPrefix("lateStop") {
                try send([ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 3)])
            } else {
                XCTAssertEqual(shutdown(fds[1], SHUT_WR), 0)
            }
            XCTAssertEqual(cleanupWaiting.wait(timeout: .now() + 5), .success)
            unblock.signal()
            if scenario.hasPrefix("lateStop") {
                if scenario.hasSuffix("Fatal") {
                    guard case .error(30, 0, 2, _, _, _, _) = try receive() else { return XCTFail("fatal cleanup") }
                } else {
                    guard case .toolsStatus(_, 1, 2, 5, 0) = try receive(), case .ack = try receive() else { return XCTFail("STOP cleanup") }
                }
            }
            wait(for: [finished], timeout: 20)
            if scenario.hasSuffix("Safe") || scenario.hasSuffix("Fatal") {
                XCTAssertEqual(captured, 0)
            } else {
                XCTAssertNotEqual(captured, 0)
                XCTAssertEqual(od_tools_media_release_v1(captured), 10)
            }
            return
        }
        if scenario == "lateCancel" {
            XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
            try send([ControlV3.Message.cancel(config: 1, preparation: 1, request: 2).frame(requestID: 3)])
            guard case .ack = try receive(), case .toolsStatus(_, 1, 2, 2, 0) = try receive() else { unblock.signal(); return XCTFail("CANCEL") }
            unblock.signal()
            guard case .toolsStatus(_, 1, 2, 5, 0) = try receive() else { return XCTFail("late cancellation") }
            XCTAssertNotEqual(captured, 0)
            XCTAssertEqual(od_tools_media_release_v1(captured), 10)
            try send([ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 4)])
            guard case .ack = try receive() else { return XCTFail("STOP") }
            wait(for: [finished], timeout: 20)
            return
        }
        guard case .toolsStatus(_, 1, 2, 3, 0) = try receive() else { return XCTFail("READY") }
        // Every rejected request is followed by another request using the same live slot.
        let invalid: [(ControlV3.Message, UInt32)] = [
            (.start(operation: 0, config: 2, preparation: 1), 5),
            (.start(operation: 0, config: 1, preparation: 2), 14),
            (.cancel(config: 2, preparation: 1, request: 2), 5),
            (.cancel(config: 1, preparation: 2, request: 2), 14),
            (.cancel(config: 1, preparation: 1, request: 99), 14),
            (.prepare(config: 1, release: Array("/".utf8)), 11),
            (.prepare(config: 1, release: Array("1.0".utf8)), 12),
        ]
        for (index, item) in invalid.enumerated() {
            try send([item.0.frame(requestID: UInt32(index + 3))])
            guard case let .error(code, _, _, _, _, _, _) = try receive(), code == item.1 else {
                return XCTFail("unexpected refusal for rejected request \(index)")
            }
        }
        XCTAssertNotEqual(captured, 0)
        if scenario == "eof" {
            XCTAssertEqual(shutdown(fds[1], SHUT_WR), 0)
        } else if scenario == "cancel" {
            try send([ControlV3.Message.cancel(config: 1, preparation: 1, request: 2).frame(requestID: 10)])
            guard case .ack = try receive() else { return XCTFail("CANCEL") }
            XCTAssertEqual(od_tools_media_release_v1(captured), 10)
            try send([ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 11)])
            guard case .ack = try receive() else { return XCTFail("STOP") }
        } else if scenario == "refusal" || scenario == "createRefusal" {
            let operation: UInt64 = scenario == "refusal" ? 1 : 0
            try send([ControlV3.Message.start(operation: operation, config: 1, preparation: 1).frame(requestID: 10)])
            let expected: UInt32 = scenario == "refusal" ? 9 : 21
            guard case let .error(code, _, _, _, _, _, _) = try receive(), code == expected else { return XCTFail("START refusal") }
            if scenario == "createRefusal" {
                eventsLock.lock(); let observed = createResult; eventsLock.unlock()
                XCTAssertEqual(observed?.0, 6)
                XCTAssertEqual(observed?.1, captured, "ABI must return the original token before cleanup")
                XCTAssertEqual(observed?.2, 0)
            }
            XCTAssertEqual(od_tools_media_release_v1(captured), 10)
            try send([ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 11)])
            guard case .ack = try receive() else { return XCTFail("STOP") }
        } else {
            let start = try ControlV3.Message.start(operation: 0, config: 1, preparation: 1).frame(requestID: 10)
            try send([start, start])
            guard case .ack(_, 0, _, _, 1) = try receive(), case .ack(_, 1, _, _, 1) = try receive() else { return XCTFail("START") }
            XCTAssertEqual(od_tools_media_release_v1(captured), 10)
            #if S11_27_STOP_FIXTURE
            if inFlight { XCTAssertEqual(fixtureWait(), 0) }
            else { XCTAssertEqual(quantumReturned.wait(timeout: .now() + 10), .success) }
            #else
            XCTAssertEqual(quantumReturned.wait(timeout: .now() + 10), .success)
            #endif
            if scenario == "transferEOF" || scenario == "transferInFlightEOF" {
                XCTAssertEqual(shutdown(fds[1], SHUT_WR), 0)
            } else {
                try send([ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 11)])
            }
            XCTAssertEqual(stopCalled.wait(timeout: .now() + 10), .success)
            if inFlight {
                eventsLock.lock(); let handle = createResult?.2 ?? 0; eventsLock.unlock()
                XCTAssertNotEqual(handle, 0)
                XCTAssertEqual(od_product_session_destroy_v1(handle), 4)
                #if S11_27_STOP_FIXTURE
                fixtureRelease()
                #endif
            } else {
                XCTAssertEqual(hostFinished.wait(timeout: .now() + .milliseconds(100)), .timedOut)
            }
            if scenario == "transfer" {
                var descriptor = pollfd(fd: fds[1], events: Int16(POLLIN), revents: 0)
                XCTAssertEqual(poll(&descriptor, 1, 100), 0, "STOP ACK arrived before quantum result")
            }
            allowQuantumResult.signal()
            if scenario == "transfer" || scenario == "transferInFlight" {
                guard case .ack = try receive() else { return XCTFail("STOP") }
            }
        }
        wait(for: [finished], timeout: 20)
        if scenario.hasPrefix("transfer") {
            eventsLock.lock(); let recorded = events; eventsLock.unlock()
            XCTAssertEqual(recorded.map { $0.0 }, inFlight ? ["stop", "quantum", "destroy"] : ["quantum", "stop", "destroy"])
            XCTAssertEqual(recorded.map { $0.1 }, [0, 0, 0])
        }
        XCTAssertNotEqual(captured, 0)
        XCTAssertEqual(od_tools_media_release_v1(captured), 10)
        if inFlight {
            var config = od_product_session_config_v1(struct_size: 40, flags: 0, profile: 1, vcpu_count: 1, ram_bytes: 128 * 1024 * 1024, rtc_base_unix_seconds: 0, reserved0: 0)
            var media: UInt64 = 0, fresh: UInt64 = 0
            XCTAssertEqual(firmware.withUnsafeBufferPointer { od_product_session_create_v1(&config, $0.baseAddress, UInt64($0.count), &media, &fresh) }, 0)
            XCTAssertNotEqual(fresh, createResult?.2)
            XCTAssertEqual(od_product_session_destroy_v1(fresh), 0)
        }
    }
    func testCancelDoesNotHideFatalCaptureError() throws { try cancelFailure(fatal: true) }
    func testCancelSuppressesSafeCaptureError() throws { try cancelFailure(fatal: false) }

    private func cancelFailure(fatal: Bool) throws {
        let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let entered = DispatchSemaphore(value: 0), unblock = DispatchSemaphore(value: 0)
        defer { unblock.signal() }
        let owner = PreparedToolsMediaOwner(testCapture: { _ in
            entered.signal(); unblock.wait()
            throw PreparedToolsMediaOwner.Failure.prepare(fatal ? 9 : 2)
        })
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { close(fds[0]); close(fds[1]) }
        var timeout = timeval(tv_sec: 10, tv_usec: 0)
        setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        let host = ControlV3Host(testFD: fds[0], bundle: temp.path, tools: owner, firmware: { nil })
        let finished = expectation(description: "host failed")
        DispatchQueue.global().async { XCTAssertEqual(host.serve(), fatal ? 6 : 0); finished.fulfill() }
        func send(_ frames: [ControlV3.Frame]) {
            let bytes = frames.flatMap { $0.encoded() }
            XCTAssertEqual(bytes.withUnsafeBytes { Darwin.send(fds[1], $0.baseAddress, $0.count, 0) }, bytes.count)
        }
        func exact(_ count: Int) throws -> [UInt8] {
            var result = [UInt8](repeating: 0, count: count), offset = 0
            while offset < count {
                let n = result.withUnsafeMutableBytes { Darwin.recv(fds[1], $0.baseAddress!.advanced(by: offset), count - offset, 0) }
                guard n > 0 else { throw NSError(domain: "socket", code: Int(errno)) }
                offset += n
            }
            return result
        }
        func receive() throws -> ControlV3.Message {
            let h = try exact(16)
            let size = Int(UInt32(h[12]) | UInt32(h[13]) << 8 | UInt32(h[14]) << 16 | UInt32(h[15]) << 24)
            return try ControlV3.parse(h + exact(size), direction: .towardController).message()
        }
        send([try ControlV3.Message.hello(profile: 64, required: 3, optional: 0, productVersion: 65536, mediaVersion: 65536).frame(requestID: 0)])
        guard case .ready = try receive() else { return XCTFail("READY") }
        send([try ControlV3.Message.configure(ControlV2Configure(machineProfile: 64, memoryMiB: 256), rtc: 0).frame(requestID: 1)])
        guard case .ack = try receive() else { return XCTFail("CONFIGURE") }
        send([try ControlV3.Message.prepare(config: 1, release: [97]).frame(requestID: 2)])
        guard case .ack = try receive(), case .toolsStatus(_, _, _, 1, 0) = try receive() else { return XCTFail("PREPARE") }
        XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
        send([try ControlV3.Message.cancel(config: 1, preparation: 1, request: 2).frame(requestID: 3)])
        guard case .ack(_, 0, _, _, 1) = try receive(),
              case .toolsStatus(1, 1, 2, 2, 0) = try receive() else { return XCTFail("CANCEL") }
        unblock.signal()
        if fatal {
            guard case .error(30, 0, 2, _, _, _, _) = try receive() else { return XCTFail("expected host failure") }
        } else {
            guard case .toolsStatus(1, 1, 2, 5, 0) = try receive() else { return XCTFail("expected cancellation") }
            send([try ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 4)])
            guard case .ack = try receive() else { return XCTFail("STOP") }
        }
        wait(for: [finished], timeout: 10)
    }

}
