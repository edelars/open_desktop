import Foundation
import ODShared

/// Main-thread lifecycle gate for the screen windows attached to one frame session.
/// A new run gets a new identity; callbacks from older readers cannot recreate or update windows.
final class MachineScreenCoordinator {
    struct Sinks {
        var openAuxiliary: (UUID) -> Void
        var updateWindow: (Int, FrameReaderState, ShownFrame?) -> Void
        var clearPresenter: (Int) -> Void
        var detachPresenter: (Int) -> Void
        var closeAuxiliary: () -> Void
        var stopMachine: () -> Void
        var teardownPrimarySession: () -> Void
    }

    let runID: UUID
    private let sinks: Sinks
    private var auxiliaryAnnounced = false
    private var auxiliaryClosed = false
    private var primaryClosed = false
    private var sessionEnded = false

    init(runID: UUID = UUID(), sinks: Sinks) {
        self.runID = runID
        self.sinks = sinks
    }

    func announced(screen: Int, runID callbackRunID: UUID) {
        guard accepts(callbackRunID), !sessionEnded, screen == 1, !auxiliaryAnnounced, !auxiliaryClosed else { return }
        auxiliaryAnnounced = true
        sinks.openAuxiliary(runID)
    }

    func update(screen: Int, state: FrameReaderState, shown: ShownFrame?, runID callbackRunID: UUID) {
        guard accepts(callbackRunID), !sessionEnded,
              screen == 0 || (screen == 1 && auxiliaryAnnounced && !auxiliaryClosed) else { return }
        // FrameReader clears its presenter synchronously on the reader thread when it
        // observes a non-SHOWING or terminal state. Do not clear here: this callback
        // is queued to the main thread and may run after a newer frame has committed.
        sinks.updateWindow(screen, state, shown)
    }

    /// Closing screen 1 only detaches its presenter. The shared reader/session remains alive and keeps validating it.
    func auxiliaryWindowClosed(runID callbackRunID: UUID) {
        guard accepts(callbackRunID), auxiliaryAnnounced, !auxiliaryClosed else { return }
        auxiliaryClosed = true
        sinks.clearPresenter(1)
        sinks.detachPresenter(1)
    }

    /// The primary NSWindow calls this only after its existing confirmation dialog was accepted.
    func confirmedPrimaryClose(runID callbackRunID: UUID) {
        guard accepts(callbackRunID), !sessionEnded else { return }
        sinks.stopMachine()
    }

    /// Called only after screen 0's existing close confirmation/stop policy allows the primary window to close.
    func primaryWindowClosed(runID callbackRunID: UUID) {
        guard accepts(callbackRunID), !primaryClosed else { return }
        primaryClosed = true
        sessionEnded = true
        sinks.clearPresenter(0)
        sinks.clearPresenter(1)
        if auxiliaryAnnounced && !auxiliaryClosed {
            auxiliaryClosed = true
            sinks.detachPresenter(1)
            sinks.closeAuxiliary()
        }
        sinks.teardownPrimarySession()
    }

    /// A machine stop/failure ends the frame and input session but leaves the windows available to show terminal state.
    func endSession(runID callbackRunID: UUID) {
        guard accepts(callbackRunID), !sessionEnded else { return }
        sessionEnded = true
        sinks.clearPresenter(0)
        sinks.clearPresenter(1)
    }

    private func accepts(_ callbackRunID: UUID) -> Bool {
        callbackRunID == runID && !primaryClosed
    }
}
