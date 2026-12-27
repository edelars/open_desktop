import AppKit
import SwiftUI
import XCTest
@testable import ODShared

@testable import OpenDesktop

final class DesktopAppearanceTests: XCTestCase {
    private let machineName = "Длинное русское имя машины для проверки темы оформления окна"

    func testHomeAndMachineOverviewRenderWithExplicitAppearancesAtCompactAndWideSizes() throws {
        let fixture = try makeFixture()
        defer { try? FileManager.default.removeItem(at: fixture.root) }

        let defaultsSuite = "DesktopAppearanceTests.\(UUID().uuidString)"
        let isolatedDefaults = try XCTUnwrap(UserDefaults(suiteName: defaultsSuite))
        isolatedDefaults.removePersistentDomain(forName: defaultsSuite)
        defer { isolatedDefaults.removePersistentDomain(forName: defaultsSuite) }

        let tabs = MachineTabWorkspace()
        tabs.library = fixture.library
        let machine = try XCTUnwrap(fixture.library.machines.first)
        let cases: [(name: String, appearance: NSAppearance.Name)] = [
            ("aqua", .aqua),
            ("dark-aqua", .darkAqua),
            ("high-contrast-aqua", .accessibilityHighContrastAqua),
            ("high-contrast-dark-aqua", .accessibilityHighContrastDarkAqua),
        ]
        let sizes: [(name: String, size: NSSize)] = [
            ("compact", NSSize(width: 760, height: 520)),
            ("wide", NSSize(width: 1280, height: 820)),
        ]

        for appearanceCase in cases {
            let appearance = try XCTUnwrap(NSAppearance(named: appearanceCase.appearance))
            for sizeCase in sizes {
                let home = HomeLibraryView(model: fixture.library, tabs: tabs)
                    .defaultAppStorage(isolatedDefaults)
                let homeBitmap = try render(home, size: sizeCase.size, appearance: appearance)
                assertBackgroundPixel(homeBitmap, appearance: appearance,
                                      file: "home-\(appearanceCase.name)-\(sizeCase.name).png")

                let overview = MachineOverview(machine: machine, library: fixture.library, tabs: tabs)
                    .defaultAppStorage(isolatedDefaults)
                let overviewBitmap = try render(overview, size: sizeCase.size, appearance: appearance)
                assertBackgroundPixel(overviewBitmap, appearance: appearance,
                                      file: "overview-\(appearanceCase.name)-\(sizeCase.name).png")
            }
        }
    }

    private func makeFixture() throws -> (root: URL, library: LibraryModel) {
        let root = FileManager.default.temporaryDirectory
            .appendingPathComponent("od-desktop-appearance-\(UUID().uuidString)", isDirectory: true)
        let machines = root.appendingPathComponent("machines", isDirectory: true)
        try FileManager.default.createDirectory(at: machines, withIntermediateDirectories: true)

        let bundle = machines.appendingPathComponent("AppearanceFixture.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        try BundleConfigStore.write(BundleConfig(name: machineName), bundle: bundle, mode: .create)

        let catalog = Catalog(indexURL: root.appendingPathComponent("Library.plist"), defaultDirectory: machines)
        let library = LibraryModel(
            catalog: catalog,
            vmhost: VMHostLocation(url: root.appendingPathComponent("unused-od-vmhost"), source: .argument, isExecutable: false),
            hostMemoryBytes: 8 << 30)
        library.load()
        XCTAssertEqual(library.machines.count, 1)
        XCTAssertEqual(library.machines.first?.displayName, machineName)
        return (root, library)
    }

    private func render<Content: View>(
        _ content: Content,
        size: NSSize,
        appearance: NSAppearance
    ) throws -> NSBitmapImageRep {
        let hostingView = NSHostingView(rootView: content.frame(width: size.width, height: size.height))
        hostingView.frame = NSRect(origin: .zero, size: size)
        hostingView.appearance = appearance
        hostingView.layoutSubtreeIfNeeded()

        let bitmap = try XCTUnwrap(hostingView.bitmapImageRepForCachingDisplay(in: hostingView.bounds))
        hostingView.cacheDisplay(in: hostingView.bounds, to: bitmap)
        return bitmap
    }

    private func assertBackgroundPixel(
        _ bitmap: NSBitmapImageRep,
        appearance: NSAppearance,
        file: String,
        filePath: StaticString = #filePath,
        line: UInt = #line
    ) {
        let actual = bitmap.colorAt(x: bitmap.pixelsWide - 2, y: bitmap.pixelsHigh - 2)?.usingColorSpace(.deviceRGB)
        XCTAssertNotNil(actual, "Rendered background pixel was unavailable", file: filePath, line: line)
        guard let actual else { return }

        var expected: NSColor?
        appearance.performAsCurrentDrawingAppearance {
            expected = NSColor(DesktopStyle.background).usingColorSpace(.deviceRGB)
        }
        XCTAssertNotNil(expected, "Expected background color did not resolve", file: filePath, line: line)
        guard let expected else { return }
        XCTAssertEqual(actual.redComponent, expected.redComponent, accuracy: 0.025, file: filePath, line: line)
        XCTAssertEqual(actual.greenComponent, expected.greenComponent, accuracy: 0.025, file: filePath, line: line)
        XCTAssertEqual(actual.blueComponent, expected.blueComponent, accuracy: 0.025, file: filePath, line: line)

        guard let directory = ProcessInfo.processInfo.environment["OD_WINDOW_TEST_ARTWORK_DIR"], !directory.isEmpty else { return }
        do {
            try FileManager.default.createDirectory(atPath: directory, withIntermediateDirectories: true)
            let url = URL(fileURLWithPath: directory).appendingPathComponent(file)
            if let data = bitmap.representation(using: .png, properties: [:]) { try data.write(to: url) }
        } catch {
            XCTFail("Could not export optional appearance artwork: \(error)")
        }
    }
}
