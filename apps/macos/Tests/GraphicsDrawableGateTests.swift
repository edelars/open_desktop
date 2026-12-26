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
}
#endif
