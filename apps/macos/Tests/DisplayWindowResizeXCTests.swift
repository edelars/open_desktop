import AppKit
import CryptoKit
import Metal
import XCTest
@testable import ODDisplay
@testable import ODShared

#if DEBUG
/// Opt-in native AppKit/Metal checks for S10-11. Run on the host with:
/// `OD_S10_11_NATIVE_RESIZE=1 swift test --package-path apps --filter DisplayWindowResizeXCTests`.
/// These use programmatic NSWindow resizing, not mouse-driven `inLiveResize`.
final class DisplayWindowResizeXCTests: XCTestCase {
    func testProgrammaticResizePreservesFrameAndRecomputesDrawableAndViewport() throws {
        guard ProcessInfo.processInfo.environment["OD_S10_11_NATIVE_RESIZE"] == "1" else {
            throw XCTSkip("set OD_S10_11_NATIVE_RESIZE=1 to open a native AppKit window")
        }
        guard MTLCreateSystemDefaultDevice() != nil else { throw XCTSkip("Metal is unavailable") }
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)

        let presenter: MetalPresenter
        do { presenter = try MetalPresenter() } catch { throw XCTSkip("Metal presenter unavailable: \(error)") }
        let display = DisplayWindow(
            presenter: presenter, title: "S10-11 resize test", contentSize: NSSize(width: 320, height: 240), mode: .fit)
        defer { display.window.close() }
        display.show()

        let frameWidth = 64
        let frameHeight = 48
        let generation: UInt64 = 17
        let source = makePixels(width: frameWidth, height: frameHeight)
        let accepted = AcceptedFrame(
            generation: generation, modeChangeCount: 1, width: frameWidth, height: frameHeight, stride: frameWidth * 4)
        let uploaded = source.withUnsafeBytes { raw in
            presenter.upload(pixels: raw.baseAddress!, frame: accepted)
        }
        XCTAssertTrue(uploaded)
        presenter.commit(frameGeneration: generation)
        display.update(
            state: .showing, detail: nil,
            shown: ShownFrame(width: frameWidth, height: frameHeight, modeChangeCount: 1),
            benchmarkGeneration: generation)

        let expectedSourceHash = SHA256.hash(data: Data(source))
        XCTAssertEqual(presenter.testShownGeneration, generation)
        XCTAssertEqual(presenter.frameUploadCount, 1)

        // An odd/even mix exercises AppKit layout and CAMetalLayer drawable sizing at the current host scale.
        for size in [NSSize(width: 401, height: 301), NSSize(width: 400, height: 300),
                     NSSize(width: 257, height: 145), NSSize(width: 256, height: 144)] {
            display.window.setContentSize(size)
            display.window.displayIfNeeded()
            XCTAssertTrue(waitForGeometry(display, width: Int(size.width), height: Int(size.height)))

            let geometry = display.benchmarkGeometry
            let expectedDrawable = ViewportLayout.drawableSize(
                logicalWidth: Double(geometry.logicalWidth), logicalHeight: Double(geometry.logicalHeight), scale: geometry.scale)
            XCTAssertEqual(geometry.logicalWidth, Int(size.width))
            XCTAssertEqual(geometry.logicalHeight, Int(size.height))
            XCTAssertEqual(geometry.physicalWidth, expectedDrawable.width)
            XCTAssertEqual(geometry.physicalHeight, expectedDrawable.height)
            XCTAssertEqual(geometry.scale, Double(display.window.backingScaleFactor))
            XCTAssertEqual(presenter.testShownGeneration, generation, "resize dropped the accepted generation")
            XCTAssertEqual(presenter.frameUploadCount, 1, "resize re-uploaded the retained frame")

            let exactFrame = try XCTUnwrap(presenter.renderOffscreen(
                targetWidth: frameWidth, targetHeight: frameHeight, mode: .pixelExact))
            XCTAssertEqual(exactFrame.pixels, source)
            XCTAssertEqual(SHA256.hash(data: Data(exactFrame.pixels)), expectedSourceHash)
        }

        // Exercise an odd letterbox and a crop, using the same presenter that owns the displayed frame.
        let fit = try XCTUnwrap(presenter.renderOffscreen(targetWidth: 100, targetHeight: 100, mode: .fit))
        XCTAssertEqual(fit.viewport, Viewport(x: 0, y: 12, width: 100, height: 75))
        XCTAssertTrue(fit.pixels.enumerated().allSatisfy { index, byte in
            let y = (index / 4) / 100
            return (y < 12 || y >= 87) ? byte == 0 : true
        }, "fit letterbox margins must remain transparent black")

        let cropped = try XCTUnwrap(presenter.renderOffscreen(targetWidth: 63, targetHeight: 47, mode: .pixelExact))
        XCTAssertEqual(cropped.viewport, Viewport(x: -1, y: -1, width: frameWidth, height: frameHeight))
        XCTAssertEqual(cropped.pixels, crop(source, sourceWidth: frameWidth, x: 1, y: 1, width: 63, height: 47))

        let uploadCount = presenter.frameUploadCount
        display.mode = .pixelExact
        display.window.displayIfNeeded()
        display.mode = .fit
        display.window.displayIfNeeded()
        XCTAssertEqual(presenter.testShownGeneration, generation)
        XCTAssertEqual(presenter.frameUploadCount, uploadCount, "mode toggles must redraw the retained frame")
        let afterToggle = try XCTUnwrap(presenter.renderOffscreen(
            targetWidth: frameWidth, targetHeight: frameHeight, mode: display.mode))
        XCTAssertEqual(afterToggle.pixels, source)
        XCTAssertEqual(SHA256.hash(data: Data(afterToggle.pixels)), expectedSourceHash)
    }

    private func waitForGeometry(_ display: DisplayWindow, width: Int, height: Int) -> Bool {
        let deadline = Date().addingTimeInterval(2)
        while Date() < deadline {
            RunLoop.main.run(mode: .default, before: Date().addingTimeInterval(0.01))
            let geometry = display.benchmarkGeometry
            if geometry.logicalWidth == width && geometry.logicalHeight == height
                && geometry.physicalWidth > 0 && geometry.physicalHeight > 0 {
                return true
            }
        }
        return false
    }

    private func makePixels(width: Int, height: Int) -> [UInt8] {
        var bytes = [UInt8](repeating: 0, count: width * height * 4)
        for y in 0..<height {
            for x in 0..<width {
                let offset = (y * width + x) * 4
                bytes[offset] = UInt8(truncatingIfNeeded: x * 13 + y)
                bytes[offset + 1] = UInt8(truncatingIfNeeded: y * 7 + x)
                bytes[offset + 2] = UInt8(truncatingIfNeeded: x ^ y)
                bytes[offset + 3] = 0
            }
        }
        return bytes
    }

    private func crop(_ source: [UInt8], sourceWidth: Int, x: Int, y: Int, width: Int, height: Int) -> [UInt8] {
        var result = [UInt8](repeating: 0, count: width * height * 4)
        for row in 0..<height {
            let sourceStart = ((y + row) * sourceWidth + x) * 4
            let targetStart = row * width * 4
            result.replaceSubrange(targetStart..<(targetStart + width * 4), with: source[sourceStart..<(sourceStart + width * 4)])
        }
        return result
    }
}
#endif
