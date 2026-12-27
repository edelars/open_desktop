import AppKit
import Darwin
import Metal
import ODDisplay
import XCTest
@testable import ODShared
@testable import OpenDesktop

#if DEBUG
/// Opt-in AppKit/socket check for the profile-128 resize path.
/// Run on a Mac with `OD_S10_23_NATIVE_RESIZE=1 swift test --package-path apps --filter MachineWindowResizeXCTests`.
final class MachineWindowResizeXCTests: XCTestCase {
    func testProgrammaticWindowResizeSendsLatestDrawableModeOverReaderSocket() throws {
        guard ProcessInfo.processInfo.environment["OD_S10_23_NATIVE_RESIZE"] == "1" else {
            throw XCTSkip("set OD_S10_23_NATIVE_RESIZE=1 to open a native AppKit window")
        }
        guard MTLCreateSystemDefaultDevice() != nil else { throw XCTSkip("Metal is unavailable") }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("od-resize-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let config = BundleConfig(name: "Resize test", machineProfile: .windowsX64)
        let machine = MachineController(
            entry: CatalogEntry(bundleURL: root), status: .config(.valid(config)),
            vmhost: VMHostLocation(url: URL(fileURLWithPath: "/unused/od-vmhost"), source: .argument, isExecutable: true))
        let center = MachineWindowCenter()

        var descriptors: [Int32] = [0, 0]
        let socketResult = descriptors.withUnsafeMutableBufferPointer { buffer in
            socketpair(AF_UNIX, SOCK_STREAM, 0, buffer.baseAddress!)
        }
        guard socketResult == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        let controller = try MachineWindowController(
            machine: machine, displayFD: descriptors[0], inputFD: nil, center: center, frame: nil)
        let peer = descriptors[1]
        defer {
            controller.closeWithoutQuestion()
            Darwin.close(peer)
        }
        XCTAssertTrue(controller.display.window.delegate === controller, "test exercises the production NSWindowDelegate")
        XCTAssertEqual(try receiveExactly(peer, count: 16),
                       [0x4f, 0x44, 0x46, 0x54, 4, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0])

        controller.display.window.setContentSize(NSSize(width: 401, height: 301))
        controller.display.window.setContentSize(NSSize(width: 640, height: 360))
        let geometry = try XCTUnwrap(waitForDrawable(controller.display))
        let expected = try XCTUnwrap(MachineWindowModel.displayModeRequest(
            drawableWidth: geometry.physicalWidth, drawableHeight: geometry.physicalHeight))
        XCTAssertEqual(try receiveExactly(peer, count: DisplayModeRequest.byteCount), expected.bytes)

        RunLoop.main.run(until: Date().addingTimeInterval(0.15))
        var byte: UInt8 = 0
        XCTAssertEqual(Darwin.recv(peer, &byte, 1, MSG_DONTWAIT), -1)
        XCTAssertEqual(errno, EAGAIN, "unchanged drawable dimensions must not send a duplicate")
    }

    private func waitForDrawable(_ display: DisplayWindow) -> (logicalWidth: Int, logicalHeight: Int, physicalWidth: Int, physicalHeight: Int, scale: Double)? {
        let deadline = Date().addingTimeInterval(2)
        while Date() < deadline {
            RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.01))
            let geometry = display.benchmarkGeometry
            if geometry.logicalWidth == 640 && geometry.logicalHeight == 360 && geometry.physicalWidth > 0 && geometry.physicalHeight > 0 {
                return geometry
            }
        }
        return nil
    }

    private func receiveExactly(_ fd: Int32, count: Int) throws -> [UInt8] {
        var bytes = [UInt8](repeating: 0, count: count)
        var received = 0
        let deadline = Date().addingTimeInterval(2)
        while received < count && Date() < deadline {
            let result = bytes.withUnsafeMutableBytes { raw in
                Darwin.recv(fd, raw.baseAddress! + received, count - received, MSG_DONTWAIT)
            }
            if result > 0 { received += result; continue }
            if result < 0 && (errno == EINTR || errno == EAGAIN || errno == EWOULDBLOCK) {
                RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.005))
                continue
            }
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(result == 0 ? EPIPE : errno))
        }
        guard received == count else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(ETIMEDOUT)) }
        return bytes
    }
}
#endif
