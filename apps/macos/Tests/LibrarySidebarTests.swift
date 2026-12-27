import XCTest
@testable import OpenDesktop

final class LibrarySidebarTests: XCTestCase {
    func testSearchMatchesNameProfileAndBundleWithoutCaseOrDiacriticSensitivity() {
        XCTAssertTrue(LibrarySidebarSearch.matches(query: "cafe", values: ["Café Machine", "Windows x64", "Café.odvm"]))
        XCTAssertTrue(LibrarySidebarSearch.matches(query: "WINDOWS", values: ["Café Machine", "Windows x64", "Café.odvm"]))
        XCTAssertTrue(LibrarySidebarSearch.matches(query: "  ", values: ["Any machine"]))
        XCTAssertFalse(LibrarySidebarSearch.matches(query: "linux", values: ["Café Machine", "Windows x64", "Café.odvm"]))
    }

    func testSelectionKeepsAvailableMachineAndFallsBackWhenRemoved() {
        XCTAssertEqual(LibrarySidebarSearch.retainedSelection("machine-b", availableIDs: ["machine-a", "machine-b"]), "machine-b")
        XCTAssertEqual(LibrarySidebarSearch.retainedSelection("removed", availableIDs: ["machine-a", "machine-b"]), "machine-a")
        XCTAssertNil(LibrarySidebarSearch.retainedSelection("removed", availableIDs: []))
    }
}
