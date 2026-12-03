import Metal
import ODDisplay
import ODShared
import XCTest

final class CursorPresentationTests: XCTestCase {
    func testCachedCursorIsSuppressedAfterNoSignalAndModeChangingClear() throws {
        guard MTLCreateSystemDefaultDevice() != nil else { throw XCTSkip("no Metal device") }
        let cases = ["NO_SIGNAL", "MODE_CHANGING"]

        for stateName in cases {
            try XCTContext.runActivity(named: stateName) { _ in
                let presenter: MetalPresenter
                do { presenter = try MetalPresenter() } catch { throw XCTSkip("Metal presenter unavailable: \(error)") }
                let cursor = AcceptedCursor(
                    cursorSeq: 1, enabled: true, shapeSeq: 1, width: 2, height: 2,
                    hotX: 0, hotY: 0, posX: 1, posY: 1)
                let cursorPixels = [UInt8](repeating: 0xFF, count: 2 * 2 * 4)
                let uploaded = cursorPixels.withUnsafeBytes {
                    presenter.uploadCursor(pixels: $0.baseAddress!, cursor: cursor)
                }
                XCTAssertTrue(uploaded)
                presenter.commitCursor(cursor)
                XCTAssertEqual(presenter.cursorUploadCount, 1)
                XCTAssertEqual(presenter.frameUploadCount, 0, "cursor update must not upload a frame")

                // Both reader states clear the shown frame in MachineWindowController and ViewerSession.step.
                presenter.clear()
                let pixels = presenter.renderOffscreenNoFrame(targetWidth: 4, targetHeight: 4)
                XCTAssertEqual(pixels, [UInt8](repeating: 0, count: 4 * 4 * 4), "cached cursor leaked into \(stateName)")
                XCTAssertEqual(presenter.frameUploadCount, 0)
            }
        }
    }
}
