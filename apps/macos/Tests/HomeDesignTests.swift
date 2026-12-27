import XCTest
@testable import OpenDesktop
import ODLocalization

final class HomeDesignTests: XCTestCase {
    func testHomeFilterCoversEveryMachineLifecycleState() {
        let states: [MachineRunState] = [.stopped, .starting, .running, .paused, .shuttingDown, .failed]
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.running) }, [.all, .running])
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.paused) }, [.all, .paused])
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.starting) }, [.all, .starting])
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.shuttingDown) }, [.all, .stopping])
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.stopped) }, [.all, .stopped])
        XCTAssertEqual(HomeMachineFilter.allCases.filter { $0.includes(.failed) }, [.all, .failed])
        XCTAssertEqual(states.count, 6)
    }

    func testWindowsPreviewArtworkIsAvailableFromSwiftPackageResources() throws {
        let url = try XCTUnwrap(AppLocalization.resourceURL(named: "windows-bloom", extension: "jpg"))
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
        XCTAssertEqual(values.isRegularFile, true)
        XCTAssertGreaterThan(values.fileSize ?? 0, 100_000)
    }
}
