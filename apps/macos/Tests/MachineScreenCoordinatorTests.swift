import XCTest
@testable import ODShared
@testable import OpenDesktop

private final class MachineScreenCoordinatorProbe {
    var opened: [UUID] = []
    var updates: [(Int, FrameReaderState, ShownFrame?)] = []
    var cleared: [Int] = []
    var detached: [Int] = []
    var auxiliaryClosed = 0
    var stops = 0
    var teardowns = 0

    func make(runID: UUID) -> MachineScreenCoordinator {
        MachineScreenCoordinator(runID: runID, sinks: .init(
            openAuxiliary: { [self] id in opened.append(id) },
            updateWindow: { [self] screen, state, shown in updates.append((screen, state, shown)) },
            clearPresenter: { [self] screen in cleared.append(screen) },
            detachPresenter: { [self] screen in detached.append(screen) },
            closeAuxiliary: { [self] in auxiliaryClosed += 1 },
            stopMachine: { [self] in stops += 1 },
            teardownPrimarySession: { [self] in teardowns += 1 }))
    }
}

final class MachineScreenCoordinatorXCTests: XCTestCase {
    func testScreenOneWindowIsCreatedOnlyAfterItsAnnouncementAndOnlyOnce() {
        let probe = MachineScreenCoordinatorProbe()
        let runID = UUID()
        let coordinator = probe.make(runID: runID)

        coordinator.announced(screen: 0, runID: runID)
        XCTAssertTrue(probe.opened.isEmpty, "screen 0 announcement does not create an auxiliary window")
        coordinator.update(screen: 1, state: .showing, shown: nil, runID: runID)
        XCTAssertTrue(probe.updates.isEmpty, "unannounced screen 1 has no window to update")

        coordinator.announced(screen: 1, runID: runID)
        coordinator.announced(screen: 1, runID: runID)
        XCTAssertEqual(probe.opened, [runID])
        coordinator.update(screen: 1, state: .showing, shown: nil, runID: runID)
        XCTAssertEqual(probe.updates.map(\.0), [1])
    }

    func testAuxiliaryCloseDetachesOnlyItsPresenterAndDoesNotStopOrTearDownMachine() {
        let probe = MachineScreenCoordinatorProbe()
        let runID = UUID()
        let coordinator = probe.make(runID: runID)
        coordinator.announced(screen: 1, runID: runID)

        coordinator.auxiliaryWindowClosed(runID: runID)
        coordinator.update(screen: 1, state: .showing, shown: nil, runID: runID)
        coordinator.announced(screen: 1, runID: runID)
        coordinator.update(screen: 0, state: .showing, shown: nil, runID: runID)

        XCTAssertEqual(probe.cleared, [1])
        XCTAssertEqual(probe.detached, [1])
        XCTAssertEqual(probe.opened, [runID], "later frames/duplicate announcements do not reopen a user-closed auxiliary window")
        XCTAssertEqual(probe.updates.map(\.0), [0], "screen 0 keeps receiving updates")
        XCTAssertEqual(probe.stops, 0)
        XCTAssertEqual(probe.teardowns, 0)
    }

    func testDelayedNonShowingCallbackCannotClearANewerReaderCommittedFrame() {
        let runID = UUID()
        var visibleFrame: String? = nil
        var pendingMainCallbacks: [() -> Void] = []
        let coordinator = MachineScreenCoordinator(runID: runID, sinks: .init(
            openAuxiliary: { _ in },
            updateWindow: { _, _, _ in },
            clearPresenter: { _ in visibleFrame = nil },
            detachPresenter: { _ in }, closeAuxiliary: {}, stopMachine: {}, teardownPrimarySession: {}))
        coordinator.announced(screen: 1, runID: runID)

        // Enqueue NO_SIGNAL then SHOWING as FrameReader does from its single reader
        // thread. The reader commits a newer texture before the main queue drains either.
        pendingMainCallbacks.append {
            coordinator.update(screen: 1, state: .noSignal, shown: nil, runID: runID)
        }
        pendingMainCallbacks.append {
            coordinator.update(screen: 1, state: .showing,
                               shown: ShownFrame(width: 80, height: 60, modeChangeCount: 1), runID: runID)
        }
        visibleFrame = "new-frame"
        for callback in pendingMainCallbacks { callback() }
        XCTAssertEqual(visibleFrame, "new-frame", "a delayed state callback must not clear a newer committed texture")
    }

    func testDisabledAndTerminalStatesArePublishedWithoutMainThreadTextureClears() {
        let probe = MachineScreenCoordinatorProbe()
        let runID = UUID()
        let coordinator = probe.make(runID: runID)
        coordinator.announced(screen: 1, runID: runID)

        coordinator.update(screen: 1, state: .disabled, shown: nil, runID: runID)
        coordinator.update(screen: 0, state: .showing, shown: nil, runID: runID)
        coordinator.update(screen: 1, state: .disconnected("EOF"), shown: nil, runID: runID)
        XCTAssertEqual(probe.updates.map(\.0), [1, 0, 1])
        XCTAssertTrue(probe.cleared.isEmpty, "FrameReader clears pixels synchronously before publishing state")
    }

    func testPrimaryStopRequiresExistingConfirmationAndCloseTearsDownSharedSessionOnce() {
        let probe = MachineScreenCoordinatorProbe()
        let runID = UUID()
        let coordinator = probe.make(runID: runID)
        coordinator.announced(screen: 1, runID: runID)

        XCTAssertEqual(MachineWindowModel.closePolicy(run: .running, hasSession: true, canStop: true), .confirmStop)
        XCTAssertEqual(probe.stops, 0, "no STOP is sent before the existing user confirmation")
        coordinator.confirmedPrimaryClose(runID: runID)
        XCTAssertEqual(probe.stops, 1, "confirmed screen 0 close uses the existing STOP path")
        coordinator.primaryWindowClosed(runID: runID)
        coordinator.primaryWindowClosed(runID: runID)
        XCTAssertEqual(probe.auxiliaryClosed, 1)
        XCTAssertEqual(probe.detached, [1])
        XCTAssertEqual(probe.cleared, [0, 1])
        XCTAssertEqual(probe.teardowns, 1)
    }

    func testCallbacksFromAnEarlierRunCannotRecreateOrUpdateWindows() {
        let oldProbe = MachineScreenCoordinatorProbe()
        let oldID = UUID()
        let old = oldProbe.make(runID: oldID)
        old.primaryWindowClosed(runID: oldID)

        old.announced(screen: 1, runID: oldID)
        old.update(screen: 0, state: .showing, shown: nil, runID: oldID)
        old.update(screen: 1, state: .showing, shown: nil, runID: oldID)
        old.announced(screen: 1, runID: UUID())

        XCTAssertTrue(oldProbe.opened.isEmpty)
        XCTAssertTrue(oldProbe.updates.isEmpty)

        let newProbe = MachineScreenCoordinatorProbe()
        let newID = UUID()
        let new = newProbe.make(runID: newID)
        new.announced(screen: 1, runID: oldID)
        new.announced(screen: 1, runID: newID)
        XCTAssertEqual(newProbe.opened, [newID])
    }

    func testCallbacksAfterRunEndCannotReplaceTerminalWindowState() {
        let probe = MachineScreenCoordinatorProbe()
        let runID = UUID()
        let coordinator = probe.make(runID: runID)
        coordinator.announced(screen: 1, runID: runID)
        coordinator.endSession(runID: runID)
        let clearsAtEnd = probe.cleared

        coordinator.update(screen: 0, state: .showing, shown: ShownFrame(width: 64, height: 48, modeChangeCount: 1), runID: runID)
        coordinator.update(screen: 1, state: .showing, shown: ShownFrame(width: 80, height: 60, modeChangeCount: 1), runID: runID)
        coordinator.announced(screen: 1, runID: runID)

        XCTAssertTrue(probe.updates.isEmpty)
        XCTAssertEqual(probe.cleared, clearsAtEnd, "a late frame callback cannot restore a cleared presenter")
        XCTAssertEqual(probe.opened, [runID])
        XCTAssertEqual(probe.stops, 0)
        XCTAssertEqual(probe.teardowns, 0, "end-of-run was already handled by the owner")
    }
}
