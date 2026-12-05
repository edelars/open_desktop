import AppKit
import Darwin
import Metal
import XCTest
@testable import ODDisplay
@testable import ODShared

#if DEBUG
/// Opt-in native AppKit checks for the S10-16 local keyboard event monitor.
/// Run with `OD_S10_16_NATIVE_MONITOR=1 swift test --package-path apps --filter DisplayWindowInputXCTests`.
/// Tests dispatch local synthetic NSEvents through NSApplication; they never use global event injection.
final class DisplayWindowInputXCTests: XCTestCase {
    func testCapturedKeyDownAndUpAreConsumedAndEmitOneUsageEach() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: true)
        defer { harness.close() }

        NSApplication.shared.sendEvent(try keyEvent(type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a"))
        NSApplication.shared.sendEvent(try keyEvent(type: .keyUp, window: harness.display.window, keyCode: 0, characters: "a"))

        XCTAssertEqual(harness.spy.keyDownCount, 0, "captured keyDown must be consumed by the local monitor")
        XCTAssertEqual(harness.spy.keyUpCount, 0, "captured keyUp must be consumed by the local monitor")
        XCTAssertEqual(try drainMessages(fd: harness.peer), [
            .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: true)),
            .usage(InputUsage(page: InputUsagePage.keyboard, id: 0x04, down: false)),
        ])
    }

    func testCtrlAltDeleteSendsThreeDownsThenThreeUpsInReverse() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: true)
        defer { harness.close() }
        harness.display.sendCtrlAltDelete()
        let keyboard = InputUsagePage.keyboard
        XCTAssertEqual(try drainMessages(fd: harness.peer), [
            .usage(InputUsage(page: keyboard, id: 0xE0, down: true)), .usage(InputUsage(page: keyboard, id: 0xE2, down: true)),
            .usage(InputUsage(page: keyboard, id: 0x4C, down: true)), .usage(InputUsage(page: keyboard, id: 0x4C, down: false)),
            .usage(InputUsage(page: keyboard, id: 0xE2, down: false)), .usage(InputUsage(page: keyboard, id: 0xE0, down: false)),
        ])
    }

    func testCapturedRepeatAndReleaseChordAreConsumedWithoutDuplicateUsage() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: true)
        defer { harness.close() }
        harness.display.keyChordHandler = { code, flags in code == 5 && flags.contains([.control, .option, .command]) }

        NSApplication.shared.sendEvent(try keyEvent(
            type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a", isARepeat: true))
        NSApplication.shared.sendEvent(try keyEvent(
            type: .keyDown, window: harness.display.window, keyCode: 5, characters: "g",
            modifierFlags: [.control, .option, .command]))

        XCTAssertEqual(harness.input.counters.ignoredRepeats, 1)
        XCTAssertEqual(harness.spy.keyDownCount, 0, "repeat and release chord must not reach the AppKit responder")
        XCTAssertEqual(try drainMessages(fd: harness.peer), [])
    }

    func testHandshakeCapturedKeyIsConsumedBeforeAppKitEvenWhenItIsNotReady() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: false)
        defer { harness.close() }

        NSApplication.shared.sendEvent(try keyEvent(type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a"))

        XCTAssertEqual(harness.input.counters.droppedNotReady, 1)
        XCTAssertEqual(harness.spy.keyDownCount, 0, "captured keys remain consumed while the channel handshakes")
        XCTAssertEqual(try drainMessages(fd: harness.peer), [])
    }

    func testUncapturedClosedUnboundAndTornDownWindowsPassKeysToAppKit() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: true)
        defer { harness.close() }

        harness.display.setInputCaptured(false)
        NSApplication.shared.sendEvent(try keyEvent(type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a"))
        XCTAssertEqual(harness.spy.keyDownCount, 1, "uncaptured input must continue through AppKit")

        harness.display.setInputCaptured(true)
        harness.input.shutdown()
        NSApplication.shared.sendEvent(try keyEvent(type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a"))
        XCTAssertEqual(harness.spy.keyDownCount, 2, "closed input channel must not keep consuming events")

    }

    func testWindowWithoutInputChannelUsesNormalAppKitDispatch() throws {
        try requireNativeWindowEnabled()
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let display = DisplayWindow(
            presenter: try makePresenter(), title: "S10-16 no-input test",
            contentSize: NSSize(width: 320, height: 240), mode: .fit)
        defer { display.window.close() }
        display.show()
        let spy = KeyEventSpyView(frame: display.window.contentView?.bounds ?? .zero)
        display.window.contentView?.addSubview(spy)
        XCTAssertTrue(display.window.makeFirstResponder(spy))

        app.sendEvent(try keyEvent(type: .keyDown, window: display.window, keyCode: 0, characters: "a"))

        XCTAssertEqual(spy.keyDownCount, 1, "an unbound window must keep ordinary AppKit dispatch")
    }

    func testRemovingMonitorRestoresNormalAppKitDispatch() throws {
        try requireNativeWindowEnabled()
        let harness = try makeHarness(ready: false)
        defer { harness.close() }
        harness.display.tearDownInput()
        harness.display.window.makeKeyAndOrderFront(nil)
        XCTAssertTrue(harness.display.window.makeFirstResponder(harness.spy))
        NSApplication.shared.sendEvent(try keyEvent(type: .keyDown, window: harness.display.window, keyCode: 0, characters: "a"))
        XCTAssertEqual(harness.spy.keyDownCount, 1, "event monitor removal must restore normal AppKit dispatch")
    }

    private struct Harness {
        let display: DisplayWindow
        let input: InputChannelUI
        let peer: Int32
        let spy: KeyEventSpyView

        func close() {
            display.tearDownInput()
            display.window.close()
            Darwin.close(peer)
        }
    }

    private func makeHarness(ready: Bool) throws -> Harness {
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let presenter = try makePresenter()
        var descriptors: [Int32] = [-1, -1]
        guard socketpair(AF_UNIX, Int32(SOCK_STREAM), 0, &descriptors) == 0 else {
            throw XCTSkip("could not create local input socketpair")
        }
        let input: InputChannelUI
        do { input = try InputChannelUI(fd: descriptors[0]) }
        catch {
            Darwin.close(descriptors[1])
            throw error
        }
        if ready {
            input.start(attachTimer: false)
            let hello = try drainMessages(fd: descriptors[1])
            XCTAssertEqual(hello, [.hello])
            let accept = InputMessage.accept(flags: 0).encoded()
            let sent = accept.withUnsafeBytes { Darwin.write(descriptors[1], $0.baseAddress!, $0.count) }
            XCTAssertEqual(sent, accept.count)
            input.pump()
            XCTAssertEqual(input.state, .ready)
        }

        let display = DisplayWindow(
            presenter: presenter, title: "S10-16 keyboard monitor test",
            contentSize: NSSize(width: 320, height: 240), mode: .fit, input: input)
        display.show()
        input.windowFocus(gained: true)
        let spy = KeyEventSpyView(frame: display.window.contentView?.bounds ?? .zero)
        display.window.contentView?.addSubview(spy)
        XCTAssertTrue(display.window.makeFirstResponder(spy))
        _ = try drainMessages(fd: descriptors[1]) // discard HELLO/FOCUS setup records
        return Harness(display: display, input: input, peer: descriptors[1], spy: spy)
    }

    private func requireNativeWindowEnabled() throws {
        guard ProcessInfo.processInfo.environment["OD_S10_16_NATIVE_MONITOR"] == "1" else {
            throw XCTSkip("set OD_S10_16_NATIVE_MONITOR=1 to exercise the native AppKit local monitor")
        }
        guard MTLCreateSystemDefaultDevice() != nil else { throw XCTSkip("Metal is unavailable") }
    }

    private func makePresenter() throws -> MetalPresenter {
        do { return try MetalPresenter() } catch { throw XCTSkip("Metal presenter unavailable: \(error)") }
    }

    private func keyEvent(
        type: NSEvent.EventType, window: NSWindow, keyCode: UInt16, characters: String,
        modifierFlags: NSEvent.ModifierFlags = [], isARepeat: Bool = false
    ) throws -> NSEvent {
        guard let event = NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: modifierFlags, timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: window.windowNumber, context: nil, characters: characters,
            charactersIgnoringModifiers: characters, isARepeat: isARepeat, keyCode: keyCode
        ) else { throw XCTSkip("could not create a local synthetic key event") }
        return event
    }

    private func drainMessages(fd: Int32) throws -> [InputMessage] {
        var decoder = InputDecoder(direction: .uiToHost)
        var messages: [InputMessage] = []
        var bytes = [UInt8](repeating: 0, count: 1024)
        while true {
            let count = bytes.withUnsafeMutableBytes { recv(fd, $0.baseAddress!, $0.count, MSG_DONTWAIT) }
            if count > 0 {
                messages += try decoder.append(Array(bytes[0..<count]))
                continue
            }
            if count == 0 || errno == EAGAIN || errno == EWOULDBLOCK { return messages }
            throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno))
        }
    }
}

private final class KeyEventSpyView: NSView {
    private(set) var keyDownCount = 0
    private(set) var keyUpCount = 0
    override var acceptsFirstResponder: Bool { true }
    override func keyDown(with event: NSEvent) { keyDownCount += 1 }
    override func keyUp(with event: NSEvent) { keyUpCount += 1 }
}
#endif
