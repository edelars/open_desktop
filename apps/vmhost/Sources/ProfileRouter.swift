import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

// What the I/O loop of the v2 connection needs of the profile runner besides the lifecycle (`ProfileRunner`): the frame link, the polling
// of the machine and the sink of the input channel. `DisplayProfileRunner` (test-only profiles and the firmware-owner fixture) and
// `WindowsMachineRunner` (profile 128) both are one; `ProfileRouter` picks the one that `START` selected, so the connection and the
// lifecycle keep one runner object for the whole life of the process.
protocol ConnectionRunner: ProfileRunner {
    var isPolling: Bool { get }
    var pollCount: UInt64 { get }
    var framesPublished: UInt64 { get }
    func pollOnce() throws
    /// Destroys everything after an error or an EOF, without reporting.
    func teardown()

    var displayDescriptor: Int32? { get }
    var displayPollEvents: Int16 { get }
    func serviceDisplay(revents: Int16)

    func currentInputMode() -> InputDisplayMode?
    var hasInputOwner: Bool { get }
    var pauseOwnerInputDrain: Bool { get }
    func submitOwnerInput(_ record: InputRecord, mode: InputDisplayMode?) -> InputHostChannel.OwnerDisposition
    func serviceOwnerSafePoint() -> Bool
}

extension DisplayProfileRunner: ConnectionRunner {}

final class ProfileRouter: ConnectionRunner, SessionAgentChannelProvider, Stage11AgentProbeSnapshotProvider {
    let display: DisplayProfileRunner
    let windows: WindowsMachineRunner?
    private var active: ConnectionRunner

    init(display: DisplayProfileRunner, windows: WindowsMachineRunner?) {
        self.display = display
        self.windows = windows
        active = display
    }

    var activeIsWindows: Bool { windows != nil && active === windows }

    func start(profile: UInt32, screens: Int) throws {
        if profile == ControlV2Configure.windowsX64Profile {
            guard let windows else { throw FrameTransportError.hostRefusal("profile 128 without the od-runner helper") }
            active = windows
        } else {
            active = display
        }
        do { try active.start(profile: profile, screens: screens) } catch { active = display; throw error }
    }

    func pause() throws { try active.pause() }
    func resume(reason: ControlV2Reason) throws { try active.resume(reason: reason) }

    func stop() throws {
        defer { active = display }
        try active.stop()
    }

    func teardown() {
        windows?.teardown()
        display.teardown()
        active = display
    }

    var isPolling: Bool { active.isPolling }
    var pollCount: UInt64 { active.pollCount }
    var framesPublished: UInt64 { active.framesPublished }
    func pollOnce() throws { try active.pollOnce() }

    var displayDescriptor: Int32? { active.displayDescriptor }
    var displayPollEvents: Int16 { active.displayPollEvents }
    func serviceDisplay(revents: Int16) { active.serviceDisplay(revents: revents) }

    func currentInputMode() -> InputDisplayMode? { active.currentInputMode() }
    var hasInputOwner: Bool { active.hasInputOwner }
    var pauseOwnerInputDrain: Bool { active.pauseOwnerInputDrain }
    func submitOwnerInput(_ record: InputRecord, mode: InputDisplayMode?) -> InputHostChannel.OwnerDisposition {
        active.submitOwnerInput(record, mode: mode)
    }
    func serviceOwnerSafePoint() -> Bool { active.serviceOwnerSafePoint() }

    // The session-owned COM2 channel and the profile-32 snapshot exist only for the display runner.
    func makeSessionAgentChannel() throws -> AgentByteChannel { try display.makeSessionAgentChannel() }
    func stage11AgentProbeSnapshot() throws -> Stage11AgentProbeSnapshot { try display.stage11AgentProbeSnapshot() }
}
