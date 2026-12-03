import Darwin
import Foundation
import ODShared
import XCTest
@testable import od_vmhost

final class ControlV3StartFenceTests: XCTestCase {
    func testStartAckLastByteAndPreFenceTeardown() throws {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: temp) }
        let firmwareURL = temp.appendingPathComponent("firmware.bin")
        let process = Process(); process.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        process.arguments = [root.appendingPathComponent("tools/build/build_firmware.py").path, "--smoke", "--out", firmwareURL.path]
        try process.run(); process.waitUntilExit()
        XCTAssertEqual(process.terminationStatus, 0)
        let firmware = [UInt8](try Data(contentsOf: firmwareURL))

        for scenario in ["release", "stop", "eof", "failure", "sendFailure"] {
            let bundle = temp.appendingPathComponent(scenario)
            try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
            var fds: [Int32] = [0, 0]
            XCTAssertEqual(socketpair(AF_UNIX, SOCK_STREAM, 0, &fds), 0)
            defer { close(fds[0]); close(fds[1]) }
            var timeout = timeval(tv_sec: 10, tv_usec: 0)
            setsockopt(fds[1], SOL_SOCKET, SO_RCVTIMEO, &timeout, socklen_t(MemoryLayout<timeval>.size))
            let lock = NSLock(), held = DispatchSemaphore(value: 0), quantum = DispatchSemaphore(value: 0)
            let allowQuantum = DispatchSemaphore(value: 0)
            let stopCalled = DispatchSemaphore(value: 0)
            let ownerAtFence = DispatchSemaphore(value: 0), allowOwner = DispatchSemaphore(value: 0)
            defer { allowOwner.signal(); allowQuantum.signal() }
            var mode = 0, signalled = false, barrierReached = false, events: [(String, UInt32)] = []
            let host = ControlV3Host(testFD: fds[0], bundle: bundle.path, tools: PreparedToolsMediaOwner(), firmware: { firmware }, writeLimit: { offset, total in
                lock.lock(); defer { lock.unlock() }
                if offset < total - 1 { return total - 1 - offset }
                if !signalled { signalled = true; held.signal() }
                return mode == 0 ? 0 : (mode == 1 ? 1 : -1)
            }, abiObserver: { name, status in
                lock.lock(); events.append((name, status)); let shouldWait = mode == 1; lock.unlock()
                if name == "quantum" { quantum.signal(); if shouldWait { allowQuantum.wait() } }
                if name == "stop" { stopCalled.signal() }
            }, afterDrain: { syncWorker in
                lock.lock(); let shouldBarrier = signalled && !barrierReached
                if shouldBarrier { barrierReached = true }; lock.unlock()
                if shouldBarrier { syncWorker(); ownerAtFence.signal(); allowOwner.wait() }
            })
            let finished = expectation(description: "host \(scenario) stopped")
            DispatchQueue.global().async {
                let result = host.serve()
                XCTAssertEqual(result, scenario == "release" || scenario == "stop" ? 0 : 6)
                finished.fulfill()
            }
            func send(_ frame: ControlV3.Frame) {
                let bytes = frame.encoded()
                XCTAssertEqual(bytes.withUnsafeBytes { Darwin.send(fds[1], $0.baseAddress, $0.count, 0) }, bytes.count)
            }
            func exact(_ count: Int) throws -> [UInt8] {
                var bytes = [UInt8](repeating: 0, count: count), offset = 0
                while offset < count {
                    let n = bytes.withUnsafeMutableBytes { Darwin.recv(fds[1], $0.baseAddress!.advanced(by: offset), count - offset, 0) }
                    guard n > 0 else { throw NSError(domain: "socket", code: Int(errno)) }
                    offset += n
                }
                return bytes
            }
            func receive() throws -> ControlV3.Message {
                let h = try exact(16)
                let size = Int(UInt32(h[12]) | UInt32(h[13]) << 8 | UInt32(h[14]) << 16 | UInt32(h[15]) << 24)
                return try ControlV3.parse(h + exact(size), direction: .towardController).message()
            }
            send(try ControlV3.Message.hello(profile: 64, required: 1, optional: 0, productVersion: 65536, mediaVersion: 0).frame(requestID: 0))
            guard case .ready = try receive() else { return XCTFail("READY \(scenario)") }
            send(try ControlV3.Message.configure(ControlV2Configure(machineProfile: 64, memoryMiB: 256), rtc: 0).frame(requestID: 1))
            guard case .ack = try receive() else { return XCTFail("CONFIGURE \(scenario)") }
            send(try ControlV3.Message.start(operation: 0, config: 1, preparation: 0).frame(requestID: 2))
            XCTAssertEqual(held.wait(timeout: .now() + 10), .success, scenario)
            XCTAssertEqual(ownerAtFence.wait(timeout: .now() + 10), .success, scenario)
            lock.lock(); XCTAssertFalse(events.contains { $0.0 == "quantum" }, scenario); lock.unlock()
            if scenario == "stop" {
                send(try ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 3))
                allowOwner.signal()
                // Wait for the real stop and destroy before allowing the ACK to drain.
                let deadline = Date().addingTimeInterval(10)
                while Date() < deadline {
                    lock.lock(); let destroyed = events.contains { $0.0 == "destroy" }; lock.unlock()
                    if destroyed { break }
                    usleep(1000)
                }
                lock.lock(); mode = 1; lock.unlock()
            } else if scenario == "sendFailure" {
                XCTAssertEqual(shutdown(fds[0], SHUT_WR), 0)
                lock.lock(); mode = 1; lock.unlock()
                allowOwner.signal()
            } else if scenario == "eof" {
                shutdown(fds[1], SHUT_WR)
                allowOwner.signal()
            } else {
                lock.lock(); mode = scenario == "release" ? 1 : 2; lock.unlock()
                allowOwner.signal()
            }
            if scenario == "release" {
                guard case .ack = try receive() else { return XCTFail("START ACK") }
                XCTAssertEqual(quantum.wait(timeout: .now() + 10), .success)
                send(try ControlV3.Message.stop(operation: 0, config: 1).frame(requestID: 3))
                XCTAssertEqual(stopCalled.wait(timeout: .now() + 10), .success)
                lock.lock()
                XCTAssertEqual(events.map { $0.0 }, ["quantum", "stop"])
                lock.unlock()
                allowQuantum.signal()
                guard case .ack = try receive() else { return XCTFail("STOP ACK") }
                lock.lock()
                XCTAssertEqual(events.map { $0.0 }, ["quantum", "stop", "destroy"])
                lock.unlock()
            } else if scenario == "stop" {
                guard case .ack = try receive(), case .ack = try receive() else { return XCTFail("START/STOP ACK") }
            }
            wait(for: [finished], timeout: 20)
            lock.lock(); let result = events; lock.unlock()
            if scenario == "sendFailure" { XCTAssertEqual(result.map { $0.0 }, ["stop", "destroy"]) }
            XCTAssertEqual(result.filter { $0.0 == "stop" }.map { $0.1 }, [0], scenario)
            XCTAssertEqual(result.filter { $0.0 == "destroy" }.map { $0.1 }, [0], scenario)
            if scenario != "release" { XCTAssertEqual(result.filter { $0.0 == "quantum" }.count, 0, scenario) }
            else { XCTAssertEqual(result.filter { $0.0 == "quantum" }.map { $0.1 }, [0]) }
        }
    }
}
