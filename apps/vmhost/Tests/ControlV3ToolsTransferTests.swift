import Darwin
import Foundation
import ODHostABI
import ODShared
import XCTest
@testable import od_vmhost

final class ControlV3ToolsTransferTests: XCTestCase {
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
    func testReadyTransfersRealTokenAndStartReplayKeepsGeneration() throws {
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
        let firmware = [UInt8](try Data(contentsOf: firmwareURL))
        let metadataBytes = try Data(contentsOf: temp.appendingPathComponent("metadata"))
        var metadata = od_tools_media_metadata_v1()
        XCTAssertEqual(metadataBytes.count, MemoryLayout.size(ofValue: metadata))
        _ = withUnsafeMutableBytes(of: &metadata) { metadataBytes.copyBytes(to: $0) }
        var captured: UInt64 = 0
        let owner = PreparedToolsMediaOwner(testCapture: { _ in
            let fd = open(temp.appendingPathComponent("tools.raw").path, O_RDONLY)
            guard fd >= 0 else { throw NSError(domain: "fixture", code: 1) }
            defer { close(fd) }
            var token: UInt64 = 0
            let status = od_tools_media_prepare_v1(fd, &metadata, &token)
            guard status == 0 else { throw NSError(domain: "fixture", code: Int(status)) }
            captured = token
            return token
        })
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { close(fds[0]); close(fds[1]) }
        var timeout = timeval(tv_sec: 20, tv_usec: 0)
        setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        let host = ControlV3Host(testFD: fds[0], bundle: bundle.path, tools: owner, firmware: { firmware })
        let finished = expectation(description: "host stopped")
        DispatchQueue.global().async { XCTAssertEqual(host.serve(), 0); finished.fulfill() }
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
        guard case .ack(_, _, _, _, 1) = try receive(), case .toolsStatus(_, 1, 2, 1, 0) = try receive(),
              case .toolsStatus(_, 1, 2, 3, 0) = try receive() else { return XCTFail("PREPARE") }
        let start = try ControlV3.Message.start(operation: 0, config: 1, preparation: 1).frame(requestID: 3)
        try send([start, start, ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 4)])
        guard case .ack(_, 0, _, _, 1) = try receive(), case .ack(_, 1, _, _, 1) = try receive(),
              case .ack = try receive() else { return XCTFail("START/STOP") }
        wait(for: [finished], timeout: 20)
        XCTAssertNotEqual(captured, 0)
        XCTAssertEqual(od_tools_media_release_v1(captured), 10)
    }
    func testCancelDoesNotHideFatalCaptureError() throws {
        let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let entered = DispatchSemaphore(value: 0), unblock = DispatchSemaphore(value: 0)
        let owner = PreparedToolsMediaOwner(testCapture: { _ in
            entered.signal(); unblock.wait()
            throw PreparedToolsMediaOwner.Failure.prepare(9)
        })
        var fds: [Int32] = [0, 0]
        XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
        defer { close(fds[0]); close(fds[1]) }
        var timeout = timeval(tv_sec: 10, tv_usec: 0)
        setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
        let host = ControlV3Host(testFD: fds[0], bundle: temp.path, tools: owner, firmware: { nil })
        let finished = expectation(description: "host failed")
        DispatchQueue.global().async { XCTAssertEqual(host.serve(), 6); finished.fulfill() }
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
        guard case .error(30, 0, 2, _, _, _, _) = try receive() else { return XCTFail("expected host failure") }
        wait(for: [finished], timeout: 10)
    }

}
