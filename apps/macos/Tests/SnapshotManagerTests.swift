import Darwin
import Foundation
import ODShared
import XCTest
@testable import OpenDesktop

final class SnapshotManagerTests: XCTestCase {
    func testNameValidationAndEncoding() {
        XCTAssertEqual(SnapshotAction.validName("  café  "), "café")
        XCTAssertNil(SnapshotAction.validName("  \n"))
        XCTAssertNil(SnapshotAction.validName("bad\u{0001}name"))
        XCTAssertNil(SnapshotAction.validName(String(repeating: "é", count: 65)))
        XCTAssertEqual(SnapshotAction.create("café").arguments, ["--action", "create", "--name-hex", "636166c3a9"])
    }

    func testInterruptedRestoreOnlyAllowsRetryOfSameSnapshot() {
        XCTAssertTrue(SnapshotAction.canRestore(snapshotID: "snapshot-a", pendingRestore: nil))
        XCTAssertTrue(SnapshotAction.canRestore(snapshotID: "snapshot-a", pendingRestore: "snapshot-a"))
        XCTAssertFalse(SnapshotAction.canRestore(snapshotID: "snapshot-b", pendingRestore: "snapshot-a"))
    }

    func testRealVMHostSnapshotRoundTripAndBusy() throws {
        guard let path = ProcessInfo.processInfo.environment["OD_SNAPSHOT_VMHOST"] else {
            throw XCTSkip("Set OD_SNAPSHOT_VMHOST to test the real VMHost and runner")
        }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let bundle = root.appendingPathComponent("Test.odvm")
        defer { try? FileManager.default.removeItem(at: root) }
        for directory in ["disks", "snapshots", "firmware", "tpm", "install", "logs"] {
            try FileManager.default.createDirectory(at: bundle.appendingPathComponent(directory), withIntermediateDirectories: true)
        }
        FileManager.default.createFile(atPath: bundle.appendingPathComponent("lock").path, contents: Data())
        let disk = bundle.appendingPathComponent("disks/system.raw")
        try Data("before".utf8).write(to: disk)
        var config = BundleConfig(name: "Snapshot test", machineProfile: .windowsX64)
        config.disks = [BundleDisk(location: .inBundle(name: BundleConfigLimits.windowsDiskName))]
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        let executable = URL(fileURLWithPath: path)
        let files = ["firmware/nvram.bin", "tpm/state.bin", "install/state.json"]
        for path in files {
            try Data("before-\(path)".utf8).write(to: bundle.appendingPathComponent(path))
        }
        let initial = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .list)
        XCTAssertEqual(initial.snapshots?.count, 0)
        XCTAssertNil(initial.pendingRestore)
        let created = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .create("test"))
        let item = try XCTUnwrap(created.snapshots?.first)
        XCTAssertEqual(item.name, "test")
        let renamed = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .rename(item.id, "renamed"))
        XCTAssertEqual(renamed.snapshots?.first?.name, "renamed")
        let listed = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .list)
        XCTAssertEqual(listed.snapshots?.first?.id, item.id)
        XCTAssertEqual(listed.snapshots?.first?.name, "renamed")
        try Data("after".utf8).write(to: disk)
        for path in files {
            try Data("after".utf8).write(to: bundle.appendingPathComponent(path))
        }
        // These files did not exist when the snapshot was taken and must disappear on restore.
        let absent = ["install/media.raw", "install/payload.raw"]
        for path in absent { try Data("new".utf8).write(to: bundle.appendingPathComponent(path)) }
        let restored = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .restore(item.id))
        XCTAssertNil(restored.pendingRestore)
        XCTAssertEqual(try Data(contentsOf: disk), Data("before".utf8))
        for path in files {
            XCTAssertEqual(try Data(contentsOf: bundle.appendingPathComponent(path)), Data("before-\(path)".utf8))
        }
        for path in absent { XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.appendingPathComponent(path).path)) }
        let deleted = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .delete(item.id))
        XCTAssertEqual(deleted.snapshots?.count, 0)
        let empty = try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .list)
        XCTAssertEqual(empty.snapshots?.count, 0)
        let fd = open(bundle.appendingPathComponent("lock").path, O_RDWR)
        XCTAssertGreaterThanOrEqual(fd, 0)
        defer { close(fd) }
        XCTAssertEqual(flock(fd, LOCK_EX | LOCK_NB), 0)
        XCTAssertThrowsError(try SnapshotRunner.run(executable: executable, bundle: bundle, identity: config.identity, action: .list)) {
            XCTAssertEqual(($0 as? SnapshotError)?.code, "busy")
        }
    }
}
