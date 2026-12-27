#if OD_GRAPHICS_LAB
import ODDisplay
import XCTest

final class GraphicsDrawableGateTests: XCTestCase {
    func testCommandThenPresentationCompletesOnce() {
        let expected = [UInt8](repeating: 0x5A, count: 16)
        var results: [([UInt8]?, Double?)] = []
        let gate = DrawableReadbackGate { pixels, time in results.append((pixels, time)) }

        gate.setCommand(expected)
        XCTAssertTrue(results.isEmpty)
        gate.setPresented(1.25)
        XCTAssertEqual(results.count, 1)
        XCTAssertEqual(results.first?.0, expected)
        XCTAssertEqual(results.first?.1, 1.25)
        gate.setPresented(2.5)
        gate.setCommand(nil)
        XCTAssertEqual(results.count, 1)
    }

    func testPresentationThenCommandCompletesOnce() {
        let expected = [UInt8](repeating: 0xA5, count: 16)
        var results: [([UInt8]?, Double?)] = []
        let gate = DrawableReadbackGate { pixels, time in results.append((pixels, time)) }

        gate.setPresented(2.0)
        XCTAssertTrue(results.isEmpty)
        gate.setCommand(expected)
        XCTAssertEqual(results.count, 1)
        XCTAssertEqual(results.first?.0, expected)
        XCTAssertEqual(results.first?.1, 2.0)
    }

    func testZeroPresentationTimeIsDeliveredForExplicitRejection() {
        var results: [([UInt8]?, Double?)] = []
        let gate = DrawableReadbackGate { pixels, time in results.append((pixels, time)) }

        gate.setPresented(0)
        gate.setCommand([UInt8](repeating: 0, count: 16))

        XCTAssertEqual(results.count, 1)
        XCTAssertEqual(results.first?.1, 0)
        XCTAssertFalse(results.first?.1.map { $0.isFinite && $0 > 0 } ?? true)
    }

    func testGateWaitsWhenEitherCallbackIsMissing() {
        var results: [([UInt8]?, Double?)] = []
        let commandOnly = DrawableReadbackGate { pixels, time in results.append((pixels, time)) }
        commandOnly.setCommand([UInt8](repeating: 1, count: 16))
        XCTAssertTrue(results.isEmpty)
        let presentationOnly = DrawableReadbackGate { pixels, time in results.append((pixels, time)) }
        presentationOnly.setPresented(1)
        XCTAssertTrue(results.isEmpty)
    }

    func testZeroThenFreshDrawablePositiveTimeKeepsFreshPixels() throws {
        let attempts = DrawableReadbackAttempts(deadline: 100)
        let firstPixels = [UInt8](repeating: 0x11, count: 1_920_000)
        let secondPixels = [UInt8](repeating: 0xCC, count: 1_920_000)
        let firstID = try XCTUnwrap(attempts.beginIfReady(now: 1, visible: true, sizeMatches: true))
        XCTAssertNil(attempts.beginIfReady(now: 2, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: firstID, pixels: firstPixels, presentedTime: 0, now: 3)), "retry")
        XCTAssertNil(attempts.beginIfReady(now: 4, visible: false, sizeMatches: true))
        XCTAssertNil(attempts.beginIfReady(now: 4, visible: true, sizeMatches: false))
        let secondID = try XCTUnwrap(attempts.beginIfReady(now: 5, visible: true, sizeMatches: true))
        XCTAssertNotEqual(firstID, secondID)
        guard case .accepted(let accepted) = attempts.complete(
            id: secondID, pixels: secondPixels, presentedTime: 1.25, now: 6
        ) else { return XCTFail("expected accepted second drawable") }
        XCTAssertEqual(accepted.first, 0xCC)
        XCTAssertNotEqual(accepted.first, firstPixels.first)
    }

    func testAttemptIdentityRejectsDuplicatesAndLateCallbacks() throws {
        let attempts = DrawableReadbackAttempts(deadline: 100)
        let pixels = [UInt8](repeating: 0x42, count: 1_920_000)
        let firstID = try XCTUnwrap(attempts.beginIfReady(now: 1, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: firstID, pixels: pixels, presentedTime: 0, now: 2)), "retry")
        XCTAssertEqual(resultName(attempts.complete(id: firstID, pixels: pixels, presentedTime: 1, now: 3)), "ignored")
        let secondID = try XCTUnwrap(attempts.beginIfReady(now: 4, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: firstID, pixels: pixels, presentedTime: 2, now: 5)), "ignored")
        XCTAssertEqual(resultName(attempts.complete(id: secondID, pixels: pixels, presentedTime: 1, now: 6)), "accepted")
        XCTAssertEqual(resultName(attempts.complete(id: secondID, pixels: pixels, presentedTime: 1, now: 7)), "ignored")
    }

    func testZeroOnlyRetriesUntilSharedDeadline() throws {
        let attempts = DrawableReadbackAttempts(deadline: 20)
        let pixels = [UInt8](repeating: 0x7A, count: 1_920_000)
        let firstID = try XCTUnwrap(attempts.beginIfReady(now: 1, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: firstID, pixels: pixels, presentedTime: 0, now: 2)), "retry")
        let secondID = try XCTUnwrap(attempts.beginIfReady(now: 3, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: secondID, pixels: pixels, presentedTime: 0, now: 19)), "retry")
        XCTAssertNil(attempts.beginIfReady(now: 20, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: secondID, pixels: pixels, presentedTime: 1, now: 20)), "ignored")
    }

    func testActiveAttemptCompletingAtDeadlineFails() throws {
        let attempts = DrawableReadbackAttempts(deadline: 20)
        let pixels = [UInt8](repeating: 0x7A, count: 1_920_000)
        let id = try XCTUnwrap(attempts.beginIfReady(now: 19, visible: true, sizeMatches: true))
        XCTAssertEqual(resultName(attempts.complete(id: id, pixels: pixels, presentedTime: 1, now: 20)), "failed")
        XCTAssertNil(attempts.beginIfReady(now: 20, visible: true, sizeMatches: true))
    }

    func testErrorsNeverRequestRetryOrAccept() throws {
        let invalid: [(pixels: [UInt8]?, time: Double?)] = [
            (nil, 0), ([UInt8](repeating: 0, count: 8), 0),
            ([UInt8](repeating: 0, count: 1_920_000), nil),
            ([UInt8](repeating: 0, count: 1_920_000), .nan),
            ([UInt8](repeating: 0, count: 1_920_000), -1),
        ]
        for item in invalid {
            let attempts = DrawableReadbackAttempts(deadline: 100)
            let id = try XCTUnwrap(attempts.beginIfReady(now: 1, visible: true, sizeMatches: true))
            XCTAssertEqual(resultName(attempts.complete(id: id, pixels: item.pixels, presentedTime: item.time, now: 2)), "failed")
            XCTAssertNil(attempts.beginIfReady(now: 3, visible: true, sizeMatches: true))
        }
    }

    func testShutdownRejectsLateCallbacks() throws {
        let attempts = DrawableReadbackAttempts(deadline: 100)
        let pixels = [UInt8](repeating: 0x20, count: 1_920_000)
        let id = try XCTUnwrap(attempts.beginIfReady(now: 1, visible: true, sizeMatches: true))
        attempts.stop()
        XCTAssertEqual(resultName(attempts.complete(id: id, pixels: pixels, presentedTime: 1, now: 2)), "ignored")
        XCTAssertNil(attempts.beginIfReady(now: 3, visible: true, sizeMatches: true))
    }

    private func resultName(_ result: DrawableAttemptResult) -> String {
        switch result {
        case .retryNextTick: return "retry"
        case .accepted: return "accepted"
        case .failed: return "failed"
        case .ignored: return "ignored"
        }
    }
}
#endif
