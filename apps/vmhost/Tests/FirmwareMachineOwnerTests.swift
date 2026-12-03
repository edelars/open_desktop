import XCTest
import ODHostABI
@testable import od_vmhost

final class FirmwareMachineOwnerXCTests: XCTestCase {
    private var imagePath: String {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        return root.appendingPathComponent("tests/fixtures/guest/stage10/display_probe_bars_64x48_seed0.img").path
    }

    func testSingleOwnerCreateRunFrameSubmitUnbindDestroy() throws {
        let owner = FirmwareMachineOwner()
        defer {
            if owner.isBound { try? owner.unbind() }
            try? owner.destroy()
        }

        try owner.create(imagePath: imagePath, withXHCI: false)
        XCTAssertTrue(owner.isCreated)
        XCTAssertFalse(owner.isBound)
        XCTAssertThrowsError(try owner.create(imagePath: imagePath, withXHCI: false), "one owner cannot create a second board")

        try owner.bind()
        XCTAssertTrue(owner.isBound)
        let run = try owner.run(instructions: 1_000_000)
        XCTAssertEqual(run.outcome, 3, "display probe halts after producing its frame")
        let frame = try owner.copyFrame()
        XCTAssertEqual(frame.info.width, 64)
        XCTAssertEqual(frame.info.height, 48)
        XCTAssertEqual(frame.info.stride, 256)
        XCTAssertEqual(frame.bytes.count, 12_288)
        XCTAssertEqual(frame.info.frame_generation, 1)
        XCTAssertEqual(frame.info.mode_epoch, 1)

        var event = od_input_event_v1()
        event.abi_version = vmhost_input_abi_version_v1()
        event.struct_size = 64
        event.kind = 1
        event.usage_page = 7
        event.usage = 0x04
        event.value = 1
        XCTAssertEqual(try owner.submit(&event), UInt32(OD_INPUT_STATUS_DEVICE_NOT_PRESENT_V1))

        try owner.unbind()
        XCTAssertFalse(owner.isBound)
        try owner.destroy()
        XCTAssertFalse(owner.isCreated)
    }

    func testDestroyFencesBoundEndpointAndClearsHandles() throws {
        let owner = FirmwareMachineOwner()
        defer {
            if owner.isBound { try? owner.unbind() }
            try? owner.destroy()
        }

        try owner.create(imagePath: imagePath, withXHCI: true)
        try owner.bind()
        XCTAssertTrue(owner.isCreated)
        XCTAssertTrue(owner.isBound)

        // The owner-level destroy must preserve the C ABI's force-destroy fallback if bounded unbind did not complete.
        try owner.destroy()
        XCTAssertFalse(owner.isCreated)
        XCTAssertFalse(owner.isBound)
    }

    func testControlLifecycleCleanupPropagatesDestroyFailure() throws {
        let machineOwner = FirmwareMachineOwner(destroyOperation: { _ in 6 })
        let inputOwner = FirmwareInputOwner(machineOwner: machineOwner)
        try inputOwner.start(imagePath: imagePath, withXHCI: true, primeQueueFull: false)
        let machine = machineOwner.machine

        XCTAssertThrowsError(try inputOwner.closeChecked(), "ControlV2 STOP must observe C ABI destroy failure")
        XCTAssertTrue(machineOwner.isCreated, "failed destroy retains the handle for teardown/recovery")
        XCTAssertFalse(machineOwner.isBound, "cleanup unbinds before attempting destroy")
        XCTAssertEqual(od_input_machine_destroy_v1(machine), UInt32(OD_INPUT_STATUS_OK_V1), "release injected-failure fixture")
    }
}
