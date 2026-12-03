import Dispatch
import XCTest
@testable import od_vmhost

final class PreparedToolsMediaOwnerTests: XCTestCase {
    func testSingleWorkerWaitsAndDeliversOnlyOnce() throws {
        let entered = DispatchSemaphore(value: 0), unblock = DispatchSemaphore(value: 0)
        let owner = PreparedToolsMediaOwner(testCapture: { release in
            XCTAssertEqual(release, "test-release")
            entered.signal()
            unblock.wait()
            return 42
        })
        try owner.prepare(release: "test-release")
        XCTAssertEqual(entered.wait(timeout: .now() + 5), .success)
        XCTAssertNil(owner.takeResult())
        XCTAssertThrowsError(try owner.prepare(release: "other"))
        unblock.signal()
        XCTAssertEqual(try owner.wait()?.get(), 42)
        XCTAssertNil(owner.takeResult())
    }
}
