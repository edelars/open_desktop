import AppKit
import Darwin
import Foundation
import Metal
import XCTest
@testable import ODDisplay
@testable import ODShared
@testable import OpenDesktop

#if DEBUG
/// Native AppKit → real VMHost profile-16 integration. Opt in with
/// `OD_S10_16_NATIVE_APP_INTEGRATION=1 swift test --package-path apps --filter MachineWindowFirmwareOwnerIntegrationXCTests`.
final class MachineWindowFirmwareOwnerIntegrationXCTests: XCTestCase {
    private final class Profile16Session: MachineSession {
        private let base: ControlClientV2

        init(base: ControlClientV2) { self.base = base }

        func requestConfigure(_ configure: ControlV2Configure, completion: @escaping ControlClientV2.Completion) {
            var testOnly = configure
            testOnly.machineProfile = ControlV2Configure.stage10FirmwareOwnerTestProfile
            testOnly.displayScreens = 1
            base.configure(testOnly, completion: completion)
        }

        func requestStart(completion: @escaping ControlClientV2.Completion) { base.start(completion: completion) }
        func requestPause(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {
            base.pause(reason: reason, completion: completion)
        }
        func requestResume(reason: ControlV2Reason, completion: @escaping ControlClientV2.Completion) {
            base.resume(reason: reason, completion: completion)
        }
        func requestStop(completion: @escaping ControlClientV2.Completion) { base.stop(completion: completion) }
        func requestQuery(completion: @escaping ControlClientV2.Completion) { base.query(completion: completion) }
        func terminateSession() { base.terminate() }
        func takeDisplaySocket() -> Int32? { base.takeDisplaySocket() }
        func takeInputSocket() -> Int32? { base.takeInputSocket() }
        var processID: pid_t? { base.processID }
    }

    func testRealMachineWindowShowsProfile16AndSendsCapturedKeyboardUsagePair() throws {
        try requireNativeAppIntegration()
        guard let realVMHost = vmhostPath() else { throw XCTSkip("od-vmhost is not built (run `swift build --package-path apps` first)") }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("od-s10-16-native-\(UUID().uuidString)", isDirectory: true)
        let bundle = root.appendingPathComponent("FirmwareOwner.odvm", isDirectory: true)
        let wrapper = root.appendingPathComponent("od-vmhost-profile16-wrapper")
        let stderrLog = root.appendingPathComponent("vmhost.stderr.log")
        let fixture = repositoryRoot.appendingPathComponent("tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img")
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let wrapperText = "#!/bin/sh\nexec \(shellQuote(realVMHost)) \"$@\" --firmware-owner-test-image \(shellQuote(fixture.path)) 2>\(shellQuote(stderrLog.path))\n"
        try Data(wrapperText.utf8).write(to: wrapper)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: wrapper.path)
        try BundleConfigStore.write(BundleConfig(name: "Firmware owner native window"), bundle: bundle, mode: .create)

        let app = NSApplication.shared
        app.setActivationPolicy(.regular)

        let location = VMHostLocation(url: wrapper, source: .argument, isExecutable: true)
        let status = CatalogBundleStatus.config(BundleConfigCodec.read(bundle: bundle))
        let launcher: MachineLauncher = { launch, handler in
            let client = try ControlClientV2.launch(launch, deliveryQueue: .main, eventHandler: handler)
            return Profile16Session(base: client)
        }
        let machine = MachineController(
            entry: CatalogEntry(bundleURL: bundle), status: status, vmhost: location, launcher: launcher)
        let center = MachineWindowCenter()
        machine.windowHost = center
        var acceptedFrames: [(screen: Int, frame: AcceptedFrame)] = []
        center.acceptedFrameObserverForTesting = { _, _, screen, frame, _, _ in
            acceptedFrames.append((screen, frame))
        }

        defer {
            if machine.hasSession {
                machine.stop()
                waitUntil("VMHost cleanup", timeout: 10) { !machine.hasSession }
            }
            let window = center.window(for: machine)
            window?.closeWithoutQuestion()
            XCTAssertFalse(machine.hasSession, "cleanup must reap the VMHost")
            XCTAssertNil(center.window(for: machine), "cleanup must close the native window")
            if let window, case .closed? = window.display.inputPhase {
                // Closing the window closes the input descriptor.
            } else {
                XCTFail("cleanup must close the input channel")
            }
        }

        machine.start()
        waitUntil("real VMHost running") { machine.runState == .running && !machine.requestInFlight }
        waitUntil("profile16 frame accepted") { !acceptedFrames.isEmpty }
        waitUntil("real input channel ready") {
            center.window(for: machine)?.display.inputPhase == .ready(guestDelivery: false)
        }

        let windowController = try XCTUnwrap(center.window(for: machine))
        XCTAssertTrue(windowController.frameState == .showing)
        XCTAssertEqual(acceptedFrames.first?.screen, 0)
        XCTAssertEqual(acceptedFrames.first?.frame.width, 64)
        XCTAssertEqual(acceptedFrames.first?.frame.height, 48)
        XCTAssertGreaterThan(acceptedFrames.first?.frame.generation ?? 0, 0)
        XCTAssertEqual(windowController.display.inputPhase, .ready(guestDelivery: false))

        app.activate(ignoringOtherApps: true)
        guard waitFor(timeout: 5, { app.isActive }) else {
            throw XCTSkip("XCTest host cannot activate AppKit (active=\(app.isActive), policy=\(app.activationPolicy().rawValue), bundle=\(Bundle.main.bundleIdentifier ?? "nil"))")
        }
        windowController.display.window.makeKeyAndOrderFront(nil)
        windowController.display.window.makeKey()
        RunLoop.main.run(until: Date().addingTimeInterval(0.1))
        guard waitFor(timeout: 5, { windowController.display.window.isKeyWindow }) else {
            throw XCTSkip("XCTest host activated AppKit but the machine window did not become key")
        }
        XCTAssertTrue(windowController.display.window.isKeyWindow)

        windowController.toggleCapture()
        XCTAssertTrue(windowController.isCaptured)
        XCTAssertEqual(windowController.display.inputPhase, .ready(guestDelivery: false))
        app.sendEvent(try keyEvent(type: .keyDown, window: windowController.display.window, characters: "a"))
        app.sendEvent(try keyEvent(type: .keyUp, window: windowController.display.window, characters: "a"))
        RunLoop.main.run(until: Date().addingTimeInterval(0.25))

        machine.pause()
        waitUntil("paused") { machine.runState == .paused && !machine.requestInFlight }
        machine.resume()
        waitUntil("resumed") { machine.runState == .running && !machine.requestInFlight }
        machine.stop()
        waitUntil("stopped and exited") { !machine.hasSession }
        XCTAssertEqual(machine.lastExit?.termination, .exited(0))
        XCTAssertTrue(windowController.isEnded)
        if case .closed? = windowController.display.inputPhase {
            // The channel descriptor is closed and the window remains with its normal stopped state.
        } else {
            XCTFail("STOP must shut down the input channel: \(String(describing: windowController.display.inputPhase))")
        }

        let diagnostic = try String(contentsOf: stderrLog, encoding: .utf8)
        XCTAssertTrue(
            diagnostic.contains("keyboardUsages=0007/0004:DOWN,0007/0004:UP keyboardUsageOverflow=0"),
            "expected exactly the accepted keyboard DOWN/UP pair, excluding focus records; stderr: \(diagnostic)")
    }

    private var repositoryRoot: URL {
        URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
    }

    private func vmhostPath() -> String? {
        let candidates = [
            Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("od-vmhost").path,
            repositoryRoot.appendingPathComponent("apps/.build/debug/od-vmhost").path,
        ]
        return candidates.first { FileManager.default.isExecutableFile(atPath: $0) }
    }

    private func shellQuote(_ value: String) -> String { "'" + value.replacingOccurrences(of: "'", with: "'\\''") + "'" }

    private func waitUntil(_ what: String, timeout: TimeInterval = 15, _ condition: () -> Bool) {
        XCTAssertTrue(waitFor(timeout: timeout, condition), "timeout waiting for: \(what)")
    }

    private func waitFor(timeout: TimeInterval = 15, _ condition: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !condition() && Date() < deadline { RunLoop.main.run(until: Date().addingTimeInterval(0.02)) }
        return condition()
    }

    private func requireNativeAppIntegration() throws {
        guard ProcessInfo.processInfo.environment["OD_S10_16_NATIVE_APP_INTEGRATION"] == "1" else {
            throw XCTSkip("set OD_S10_16_NATIVE_APP_INTEGRATION=1 to run the native VMHost/window integration")
        }
        guard MTLCreateSystemDefaultDevice() != nil else { throw XCTSkip("Metal is unavailable") }
    }

    private func keyEvent(type: NSEvent.EventType, window: NSWindow, characters: String) throws -> NSEvent {
        guard let event = NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber, context: nil, characters: characters,
            charactersIgnoringModifiers: characters, isARepeat: false, keyCode: 0
        ) else { throw XCTSkip("could not create a local synthetic key event") }
        return event
    }
}
#endif
