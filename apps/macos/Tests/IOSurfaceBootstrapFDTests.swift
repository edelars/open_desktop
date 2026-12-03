import Darwin
import Foundation
@testable import ODShared
import XCTest

#if DEBUG
private final class BootstrapRaceResults {
    private let lock = NSLock()
    private var endpoints: (Int32, Int32)?
    private var pair: Result<(parent: Int32, child: Int32), Error>?
    private var child: Result<pid_t, Error>?
    func setEndpoints(_ first: Int32, _ second: Int32) { lock.lock(); defer { lock.unlock() }; endpoints = (first, second) }
    func getEndpoints() -> (Int32, Int32)? { lock.lock(); defer { lock.unlock() }; return endpoints }
    func setPair(_ value: Result<(parent: Int32, child: Int32), Error>) { lock.lock(); defer { lock.unlock() }; pair = value }
    func getPair() -> Result<(parent: Int32, child: Int32), Error>? { lock.lock(); defer { lock.unlock() }; return pair }
    func setChild(_ value: Result<pid_t, Error>) { lock.lock(); defer { lock.unlock() }; child = value }
    func getChild() -> Result<pid_t, Error>? { lock.lock(); defer { lock.unlock() }; return child }
}
#endif

/// Descriptor inheritance only: this does not test XPC identity or IOSurface transfer.
final class IOSurfaceBootstrapFDTests: XCTestCase {
    private func helperPath() throws -> String {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            URL(fileURLWithPath: FileManager.default.currentDirectoryPath).appendingPathComponent(".build/debug/od-vmhost").path,
        ]
        guard let path = candidates.first(where: { FileManager.default.isExecutableFile(atPath: $0) }) else {
            throw XCTSkip("od-vmhost executable is not available")
        }
        return path
    }

    func testTwoRealHelpersReceiveOnlyTheirBootstrapSocket() throws {
        let path = try helperPath()
        let c1 = try VMHostLaunch.makeSocketPair()
        let b1 = try VMHostLaunch.makeIOSurfaceBootstrapSocketPair()
        let c2 = try VMHostLaunch.makeSocketPair()
        let b2 = try VMHostLaunch.makeIOSurfaceBootstrapSocketPair()
        var ownedFDs = [c1.parent, c1.child, b1.parent, b1.child, c2.parent, c2.child, b2.parent, b2.child]
        defer { ownedFDs.forEach { close($0) } }
        for fd in [b1.parent, b1.child, b2.parent, b2.child] {
            XCTAssertNotEqual(fcntl(fd, F_GETFD) & FD_CLOEXEC, 0)
        }
        XCTAssertThrowsError(try VMHostLaunch.spawnHelper(path: path, parentFD: c1.parent, childFD: c1.child,
                                                         iosurfaceBootstrap: b1))
        XCTAssertEqual(fcntl(b1.child, F_SETFD, 0), 0)
        XCTAssertThrowsError(try VMHostLaunch.spawnHelper(path: path, parentFD: c1.parent, childFD: c1.child,
                                                         iosurfaceBootstrap: b1, closeOtherDescriptors: true))
        XCTAssertEqual(fcntl(b1.child, F_SETFD, FD_CLOEXEC), 0)
        var children: [pid_t] = []
        defer { children.forEach { VMHostLaunch.terminateChild($0) } }
        let p1 = try VMHostLaunch.spawnHelper(path: path, extraArguments: ["--iosurface-bootstrap-fd-probe"],
                                               parentFD: c1.parent, childFD: c1.child, iosurfaceBootstrap: b1,
                                               closeOtherDescriptors: true)
        children.append(p1)
        let p2 = try VMHostLaunch.spawnHelper(path: path, extraArguments: ["--iosurface-bootstrap-fd-probe"],
                                               parentFD: c2.parent, childFD: c2.child, iosurfaceBootstrap: b2,
                                               closeOtherDescriptors: true)
        children.append(p2)
        close(b1.child)
        close(b2.child)
        ownedFDs.removeAll { $0 == b1.child || $0 == b2.child }
        let first = Array(UInt8(0)..<UInt8(16))
        let second = Array(UInt8(16)..<UInt8(32))
        XCTAssertEqual(first.withUnsafeBytes { write(b1.parent, $0.baseAddress, $0.count) }, 16)
        func receive(_ fd: Int32) throws -> [UInt8] {
            var result = [UInt8](repeating: 0, count: 16)
            var received = 0
            while received < 16 {
                var waiter = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
                guard poll(&waiter, 1, 5_000) > 0 else { throw VMHostLaunchError.waitFailed }
                let n = result.withUnsafeMutableBytes { read(fd, $0.baseAddress!.advanced(by: received), 16 - received) }
                guard n > 0 else { throw VMHostLaunchError.waitFailed }
                received += n
            }
            return result
        }
        XCTAssertEqual(try receive(b1.parent), first)
        XCTAssertEqual(try VMHostLaunch.waitForChild(p1), 0)
        children.removeAll { $0 == p1 }
        // The other helper is still waiting on its own fd 8. It must not hold the first child's socket open.
        var eofWait = pollfd(fd: b1.parent, events: Int16(POLLIN | POLLHUP), revents: 0)
        guard poll(&eofWait, 1, 5_000) > 0 else { throw VMHostLaunchError.waitFailed }
        var byte: UInt8 = 0
        XCTAssertEqual(read(b1.parent, &byte, 1), 0)
        XCTAssertEqual(second.withUnsafeBytes { write(b2.parent, $0.baseAddress, $0.count) }, 16)
        XCTAssertEqual(try receive(b2.parent), second)
        XCTAssertEqual(try VMHostLaunch.waitForChild(p2), 0)
        children.removeAll { $0 == p2 }
    }

    #if DEBUG
    func testConcurrentLegacySpawnCannotInheritPairBeforeCloexec() throws {
        let path = try helperPath()
        let control = try VMHostLaunch.makeSocketPair()
        defer { close(control.parent); close(control.child) }
        let created = DispatchSemaphore(value: 0)
        let releasePair = DispatchSemaphore(value: 0)
        let pairDone = DispatchSemaphore(value: 0)
        let spawnStarted = DispatchSemaphore(value: 0)
        let spawnDone = DispatchSemaphore(value: 0)
        let result = BootstrapRaceResults()
        VMHostLaunch.bootstrapPairCreatedHook = { first, second in
            result.setEndpoints(first, second)
            created.signal()
            _ = releasePair.wait(timeout: .now() + 5)
        }
        defer { VMHostLaunch.bootstrapPairCreatedHook = nil }
        DispatchQueue.global().async {
            result.setPair(Result { try VMHostLaunch.makeIOSurfaceBootstrapSocketPair() })
            pairDone.signal()
        }
        guard created.wait(timeout: .now() + 5) == .success, let endpoints = result.getEndpoints() else {
            releasePair.signal()
            throw VMHostLaunchError.waitFailed
        }
        DispatchQueue.global().async {
            spawnStarted.signal()
            result.setChild(Result {
                try VMHostLaunch.spawnHelper(path: path,
                    extraArguments: ["--iosurface-bootstrap-leak-check", String(endpoints.0), String(endpoints.1)],
                    parentFD: control.parent, childFD: control.child, closeOtherDescriptors: false)
            })
            spawnDone.signal()
        }
        guard spawnStarted.wait(timeout: .now() + 5) == .success else {
            releasePair.signal()
            throw VMHostLaunchError.waitFailed
        }
        let completedBeforeCloexec = spawnDone.wait(timeout: .now() + 0.2) == .success
        releasePair.signal()
        XCTAssertFalse(completedBeforeCloexec, "legacy spawn must wait while bootstrap descriptors are inheritable")
        guard pairDone.wait(timeout: .now() + 5) == .success,
              completedBeforeCloexec || spawnDone.wait(timeout: .now() + 5) == .success else {
            throw VMHostLaunchError.waitFailed
        }
        let pair = try XCTUnwrap(result.getPair()).get()
        defer { close(pair.parent); close(pair.child) }
        let child = try XCTUnwrap(result.getChild()).get()
        XCTAssertEqual(try VMHostLaunch.waitForChild(child), 0, "child must see both temporary descriptors closed")
    }
    #endif
}
