import XCTest
@testable import od_vmhost

final class DisplayFrameBenchmarkXCTests: XCTestCase {
    func testActiveOnlyDisplayFlagsPlusGenerationIdentifyAFrame() {
        XCTAssertTrue(s10BenchmarkHasNewActiveFrame(flags: 1, generation: 1, generationAfter: 0))
        XCTAssertTrue(s10BenchmarkHasNewActiveFrame(flags: 1, generation: 12, generationAfter: 11))
        XCTAssertFalse(s10BenchmarkHasNewActiveFrame(flags: 1, generation: 0, generationAfter: 0))
        XCTAssertFalse(s10BenchmarkHasNewActiveFrame(flags: 0, generation: 12, generationAfter: 0))
    }
}
