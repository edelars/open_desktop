import AppKit
import XCTest
@testable import ODShared
@testable import OpenDesktop

/// Exercises the catalog-to-window path with a real .odvm fixture and AppKit windows.
final class MachineTabWorkspaceSmokeXCTests: XCTestCase {
    func testOpenCatalogMachineAndRestoreWelcomeInOneTabGroup() throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            "od-tab-smoke-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let bundle = root.appendingPathComponent("Smoke VM.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        try BundleConfigStore.write(BundleConfig(name: "Smoke VM"), bundle: bundle, mode: .create)
        let vmhost = VMHostLocation(url: URL(fileURLWithPath: "/x/od-vmhost"),
                                    source: .argument, isExecutable: true)
        let library = LibraryModel(
            catalog: Catalog(indexURL: root.appendingPathComponent("Library.plist"), defaultDirectory: root),
            vmhost: vmhost, hostMemoryBytes: 64 << 30)
        library.load()
        let machine = try XCTUnwrap(library.machines.first)
        let workspace = MachineTabWorkspace()
        workspace.library = library

        let welcome = NSWindow(
            contentRect: NSRect(x: 120, y: 120, width: 680, height: 420),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered, defer: false)
        welcome.isReleasedWhenClosed = false
        welcome.contentView = NSView()
        workspace.registerWelcome(welcome, reopen: {})
        defer { welcome.close() }

        workspace.open(machine)
        let vmWindow = try XCTUnwrap(NSApp.windows.first {
            $0 !== welcome && $0.title == machine.displayName && $0.isVisible
        })
        defer { vmWindow.close() }
        XCTAssertFalse(welcome.isVisible)

        workspace.activateWelcome(nextTo: vmWindow)
        XCTAssertTrue(welcome.isVisible)
        XCTAssertFalse(vmWindow.isVisible)
        workspace.detachTab(ObjectIdentifier(vmWindow), from: welcome)
        XCTAssertTrue(workspace.canMerge)
        workspace.mergeAll()
        XCTAssertFalse(workspace.canMerge)

        workspace.requestClose(welcome)
        XCTAssertTrue(vmWindow.isVisible, "closing welcome must reveal the VM tab")
    }
}
