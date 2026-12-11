import Darwin
import Foundation
import ODShared
import XCTest
@testable import OpenDesktop

final class AdditionalDisksTests: XCTestCase {
    private func fixture() throws -> (URL, String) {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let bundle = root.appendingPathComponent("Test.odvm")
        for child in ["disks", "snapshots"] {
            try FileManager.default.createDirectory(at: bundle.appendingPathComponent(child), withIntermediateDirectories: true)
        }
        try Data([0]).write(to: bundle.appendingPathComponent("disks/system.raw"))
        var config = BundleConfig(name: "Test", machineProfile: .windowsX64)
        config.disks = [BundleDisk(location: .inBundle(name: "system.raw"))]
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        return (bundle, config.identity)
    }
    func testCreateDetachReattachDeleteAndLimit() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "one", gib: 1)
        var result = try AdditionalDiskStore.list(bundle: bundle, identity: identity)
        let first = try XCTUnwrap(result.disks.first)
        XCTAssertEqual(first.name, "data-one.raw")
        XCTAssertEqual(first.size, 1_073_741_824)
        XCTAssertTrue(first.attached)
        XCTAssertThrowsError(try AdditionalDiskStore.delete(bundle: bundle, identity: identity, disk: first))
        try AdditionalDiskStore.detach(bundle: bundle, identity: identity, disk: first)
        result = try AdditionalDiskStore.list(bundle: bundle, identity: identity)
        let detached = try XCTUnwrap(result.disks.first)
        XCTAssertFalse(detached.attached)
        try AdditionalDiskStore.attach(bundle: bundle, identity: identity, disk: detached)
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "two", gib: 1)
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "three", gib: 1)
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "four", gib: 1))
        result = try AdditionalDiskStore.list(bundle: bundle, identity: identity)
        let again = try XCTUnwrap(result.disks.first { $0.name == first.name })
        try AdditionalDiskStore.detach(bundle: bundle, identity: identity, disk: again)
        let removable = try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first { $0.name == first.name })
        try AdditionalDiskStore.delete(bundle: bundle, identity: identity, disk: removable)
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("disks/data-one.raw").path))
    }
    func testNewFileCanBeAttachedAfterAnEarlierList() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        XCTAssertTrue(try AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.isEmpty)
        let file = bundle.appendingPathComponent("disks/data-added.raw")
        let fd = open(file.path, O_CREAT | O_EXCL | O_RDWR, 0o600)
        XCTAssertGreaterThanOrEqual(fd, 0)
        XCTAssertEqual(ftruncate(fd, 1_073_741_824), 0)
        close(fd)
        try AdditionalDiskStore.attachExisting(bundle: bundle, identity: identity, name: "data-added.raw")
        XCTAssertTrue(try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first).attached)
    }
    func testMissingAttachedDiskCanBeDisconnectedButNotRecreated() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "lost", gib: 1)
        let path = bundle.appendingPathComponent("disks/data-lost.raw")
        try FileManager.default.removeItem(at: path)
        let lost = try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first)
        XCTAssertTrue(lost.attached)
        XCTAssertFalse(lost.available)
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "lost", gib: 1))
        XCTAssertFalse(FileManager.default.fileExists(atPath: path.path))
        try AdditionalDiskStore.detach(bundle: bundle, identity: identity, disk: lost)
        XCTAssertTrue(try AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.isEmpty)
    }
    func testPendingRestoreAndUnsafeLinksAreRefused() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        let marker = bundle.appendingPathComponent("snapshots/restore-pending")
        try Data("pending".utf8).write(to: marker)
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "x", gib: 1))
        try FileManager.default.removeItem(at: marker)
        let path = bundle.appendingPathComponent("disks/data-x.raw")
        try FileManager.default.createSymbolicLink(at: path, withDestinationURL: URL(fileURLWithPath: "/dev/null"))
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "x", gib: 1))
        XCTAssertTrue(try AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.isEmpty)
        XCTAssertNil(AdditionalDiskStore.slugName("../escape"))
        XCTAssertNil(AdditionalDiskStore.slugName("UPPER"))
    }
    func testBusyFileCannotBeDeleted() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "busy", gib: 1)
        let disk = try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first)
        try AdditionalDiskStore.detach(bundle: bundle, identity: identity, disk: disk)
        let detached = try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first)
        let fd = open(bundle.appendingPathComponent("disks/data-busy.raw").path, O_RDWR)
        XCTAssertGreaterThanOrEqual(fd, 0)
        defer { close(fd) }
        let result: Int32 = flock(fd, LOCK_EX | LOCK_NB)
        XCTAssertEqual(result, 0)
        XCTAssertThrowsError(try AdditionalDiskStore.delete(bundle: bundle, identity: identity, disk: detached))
    }
    func testOwnershipModesAndInvalidSizeAreRejected() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        let disks = bundle.appendingPathComponent("disks")
        XCTAssertEqual(chmod(disks.path, 0o777), 0)
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "bad", gib: 1))
        XCTAssertEqual(chmod(disks.path, 0o755), 0)
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "bad", gib: 0))
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "bad", gib: 1024))
        let small = disks.appendingPathComponent("data-small.raw")
        try Data(repeating: 0, count: 512).write(to: small)
        XCTAssertTrue(try AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.isEmpty)
    }

    func testHardLinkAndBundleLockBlockMutations() throws {
        let (bundle, identity) = try fixture()
        defer { try? FileManager.default.removeItem(at: bundle.deletingLastPathComponent()) }
        try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "linked", gib: 1)
        let disk = try XCTUnwrap(AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.first)
        try AdditionalDiskStore.detach(bundle: bundle, identity: identity, disk: disk)
        let first = bundle.appendingPathComponent("disks/data-linked.raw")
        let second = bundle.appendingPathComponent("disks/data-alias.raw")
        try FileManager.default.linkItem(at: first, to: second)
        XCTAssertTrue(try AdditionalDiskStore.list(bundle: bundle, identity: identity).disks.isEmpty)
        XCTAssertThrowsError(try AdditionalDiskStore.attach(bundle: bundle, identity: identity, disk: disk))
        try FileManager.default.removeItem(at: second)
        let lock = try BundleWriterLock.acquire(bundle: bundle)
        defer { lock.release() }
        XCTAssertThrowsError(try AdditionalDiskStore.create(bundle: bundle, identity: identity, slug: "held", gib: 1))
    }

}
