import AppKit
import XCTest
@testable import OpenDesktop

final class MachineTabWorkspaceXCTests: XCTestCase {
    private final class FrameTrackingWindow: NSWindow {
        var requestedFrames: [NSRect] = []

        override func setFrame(_ frameRect: NSRect, display flag: Bool) {
            requestedFrames.append(frameRect)
            super.setFrame(frameRect, display: flag)
        }
    }

    private func window(_ title: String) -> NSWindow {
        _ = NSApplication.shared
        let window = NSWindow(
            contentRect: NSRect(x: 120, y: 120, width: 680, height: 420),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.title = title
        window.contentView = NSView()
        return window
    }

    func testSoleWelcomeClosesAndReopensOnlyOnRequest() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        var reopenCount = 0
        workspace.registerWelcome(welcome) { reopenCount += 1 }

        XCTAssertEqual(welcome.tabbingMode, .disallowed)
        XCTAssertEqual(welcome.titlebarAccessoryViewControllers.first?.layoutAttribute, .left)
        welcome.close()
        XCTAssertFalse(welcome.isVisible)
        XCTAssertEqual(reopenCount, 0, "closing the final window must not flash a new welcome window")

        workspace.activateWelcome()
        XCTAssertEqual(reopenCount, 1)
    }

    func testReopenedWelcomeBecomesSelectedBesideExistingVM() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let vm = window("VM A")
        var reopened: NSWindow?
        defer { welcome.close(); vm.close(); reopened?.close() }
        workspace.registerWelcome(welcome) { [weak workspace] in
            let replacement = self.window("Главная")
            reopened = replacement
            workspace?.registerWelcome(replacement, reopen: {})
        }
        workspace.attach(vm, to: welcome)
        welcome.close()

        workspace.activateWelcome()
        XCTAssertTrue(reopened?.isVisible == true)
        XCTAssertFalse(vm.isVisible)
    }

    func testReusedSwiftUIWelcomeRegistersWhenItBecomesKeyAgain() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let vm = window("VM A")
        defer { welcome.close(); vm.close() }
        welcome.identifier = NSUserInterfaceItemIdentifier("library")
        workspace.registerWelcome(welcome, reopen: {})
        welcome.close()

        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: welcome)
        workspace.attach(vm, to: welcome)
        workspace.detachTab(ObjectIdentifier(welcome), from: vm)

        XCTAssertTrue(workspace.canMerge, "the reused welcome must return to the tab workspace")
    }

    func testNewTabMovesWelcomeIntoTheCurrentWindowGroup() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let vm = window("VM A")
        defer { welcome.close(); vm.close() }
        workspace.registerWelcome(welcome, reopen: {})
        workspace.attach(vm, to: nil)
        XCTAssertTrue(workspace.canMerge)

        workspace.activateWelcome(nextTo: vm)

        XCTAssertTrue(welcome.isVisible)
        XCTAssertFalse(vm.isVisible)
        XCTAssertFalse(workspace.canMerge)
        workspace.detachTab(ObjectIdentifier(vm), from: welcome)
        XCTAssertTrue(workspace.canMerge, "the VM must now be a tab in welcome's group")
    }

    func testMovingSelectedWelcomeKeepsTheSourceGroupFrame() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let firstVM = FrameTrackingWindow(
            contentRect: NSRect(x: 120, y: 120, width: 680, height: 420),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        firstVM.isReleasedWhenClosed = false
        firstVM.title = "VM A"
        firstVM.contentView = NSView()
        let secondVM = window("VM B")
        defer { welcome.close(); firstVM.close(); secondVM.close() }
        workspace.registerWelcome(welcome, reopen: {})
        workspace.attach(firstVM, to: welcome)
        workspace.activateWelcome(nextTo: firstVM)
        workspace.attach(secondVM, to: nil)
        welcome.setFrame(NSRect(x: 230, y: 180, width: 740, height: 490), display: false)
        let frameToPreserve = welcome.frame
        firstVM.requestedFrames.removeAll()

        workspace.activateWelcome(nextTo: secondVM)

        XCTAssertTrue(firstVM.isVisible)
        XCTAssertTrue(firstVM.requestedFrames.contains(frameToPreserve),
                      "the source group must receive welcome's current frame before it appears")
    }

    func testContentIsConstrainedBelowTitlebar() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        defer { welcome.close() }
        let originalContent = welcome.contentView!
        workspace.registerWelcome(welcome, reopen: {})
        welcome.contentView?.layoutSubtreeIfNeeded()

        let guide = welcome.contentLayoutGuide as! NSLayoutGuide
        XCTAssertEqual(originalContent.frame.maxY, guide.frame.maxY, accuracy: 1)
        XCTAssertLessThan(originalContent.frame.height, welcome.contentView!.bounds.height)
    }

    func testTitlebarWidthTracksWindowResize() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        defer { welcome.close() }
        workspace.registerWelcome(welcome, reopen: {})
        guard let titlebar = welcome.titlebarAccessoryViewControllers.first?.view else {
            return XCTFail("custom titlebar must exist")
        }
        let initialWidth = titlebar.frame.width

        welcome.setFrame(NSRect(x: 120, y: 120, width: 790, height: 420), display: false)
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))

        XCTAssertGreaterThan(titlebar.frame.width, initialWidth)
        XCTAssertEqual(titlebar.frame.width, welcome.frame.width - 90, accuracy: 1)
    }

    func testTitlebarLetsStandardCloseButtonReceiveMouseEvents() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        defer { welcome.close() }
        workspace.registerWelcome(welcome, reopen: {})
        welcome.display()
        guard let titlebar = welcome.titlebarAccessoryViewControllers.first?.view,
              let close = welcome.standardWindowButton(.closeButton),
              let parent = titlebar.superview else {
            return XCTFail("titlebar and native close button must exist")
        }
        let closeCenter = NSPoint(x: close.bounds.midX, y: close.bounds.midY)
        let pointInTitlebar = titlebar.convert(closeCenter, from: close)
        let pointInParent = parent.convert(pointInTitlebar, from: titlebar)
        XCTAssertTrue(titlebar.hitTest(pointInParent) === close,
                      "titlebar must route the close click to AppKit's button")
    }

    func testNativeCloseButtonClosesWelcomeWithoutReopening() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        workspace.registerWelcome(welcome, reopen: {})
        guard let close = welcome.standardWindowButton(.closeButton) else {
            return XCTFail("native close button must exist")
        }
        let buttonCenter = close.convert(NSPoint(x: close.bounds.midX, y: close.bounds.midY), to: nil)
        XCTAssertTrue(workspace.closeButton(in: welcome, at: buttonCenter) === close)
        workspace.requestClose(welcome)
        XCTAssertFalse(welcome.isVisible)
        XCTAssertNil(workspace.closeButton(in: welcome, at: buttonCenter))
    }

    func testCloseRespectsDisabledButton() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        defer { welcome.close() }
        workspace.registerWelcome(welcome, reopen: {})
        guard let close = welcome.standardWindowButton(.closeButton) else {
            return XCTFail("native close button must exist")
        }
        let buttonCenter = close.convert(NSPoint(x: close.bounds.midX, y: close.bounds.midY), to: nil)

        close.isEnabled = false
        XCTAssertNil(workspace.closeButton(in: welcome, at: buttonCenter))
        workspace.requestClose(welcome)
        XCTAssertTrue(welcome.isVisible)
        close.isEnabled = true
    }

    func testSelectionAndClosingSelectedTabShowItsNeighbor() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let vm = window("VM A")
        defer { welcome.close(); vm.close() }
        workspace.registerWelcome(welcome, reopen: {})
        workspace.attach(vm, to: welcome)

        XCTAssertFalse(welcome.isVisible)
        XCTAssertTrue(vm.isVisible)
        workspace.activateWelcome()
        XCTAssertTrue(welcome.isVisible)
        XCTAssertFalse(vm.isVisible)

        welcome.close()
        XCTAssertTrue(vm.isVisible, "closing the selected tab must show the remaining VM")
        XCTAssertFalse(workspace.canMerge)
    }

    func testDetachAndMergeKeepTheSameWindows() {
        let workspace = MachineTabWorkspace()
        let welcome = window("Главная")
        let vm = window("VM A")
        defer { welcome.close(); vm.close() }
        workspace.registerWelcome(welcome, reopen: {})
        workspace.attach(vm, to: welcome)

        workspace.detachTab(ObjectIdentifier(vm), from: vm)
        XCTAssertTrue(welcome.isVisible)
        XCTAssertTrue(vm.isVisible)
        XCTAssertTrue(workspace.canMerge)
        XCTAssertEqual(vm.tabGroup?.windows.count ?? 1, 1)
        XCTAssertFalse(vm.tabGroup?.isTabBarVisible ?? false, "custom tabs must not create a duplicate AppKit tab bar")

        workspace.mergeAll()
        XCTAssertFalse(workspace.canMerge)
        XCTAssertEqual([welcome, vm].filter(\.isVisible).count, 1)
    }

    func testDockReopenRequestsWelcomeOnlyWithoutVisibleWindows() {
        let previous = AppLifecycle.reopenWelcome
        let previousClose = AppLifecycle.lastWindowCloseUptime
        defer {
            AppLifecycle.reopenWelcome = previous
            AppLifecycle.lastWindowCloseUptime = previousClose
        }
        AppLifecycle.lastWindowCloseUptime = nil
        var reopenCount = 0
        AppLifecycle.reopenWelcome = { reopenCount += 1 }
        let delegate = AppLifecycle()
        let app = NSApplication.shared

        XCTAssertFalse(delegate.applicationShouldHandleReopen(app, hasVisibleWindows: true))
        XCTAssertEqual(reopenCount, 0)
        XCTAssertFalse(delegate.applicationShouldHandleReopen(app, hasVisibleWindows: false))
        XCTAssertEqual(reopenCount, 1)

        AppLifecycle.noteClosedFinalWindow()
        XCTAssertFalse(delegate.applicationShouldHandleReopen(app, hasVisibleWindows: false))
        XCTAssertEqual(reopenCount, 1, "closing must not immediately recreate welcome")
        AppLifecycle.lastWindowCloseUptime = ProcessInfo.processInfo.systemUptime - 1
        XCTAssertFalse(delegate.applicationShouldHandleReopen(app, hasVisibleWindows: false))
        XCTAssertEqual(reopenCount, 2, "a later Dock reopen must restore welcome")
    }
}
