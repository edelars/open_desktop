// This file is appended only to the temporary, ad-hoc signed test fixture.
@_silgen_name("fixture_snapshot_capture")
private func snapshotCapture(_ fd: Int32, _ size: UInt64, _ release: UnsafePointer<CChar>, _ hashes: UnsafePointer<UInt8>, _ output: UnsafeMutablePointer<OpaquePointer?>) -> Int32
@_silgen_name("fixture_snapshot_probe")
private func snapshotProbe(_ snapshot: OpaquePointer, _ bytes: UnsafePointer<UInt8>, _ count: Int) -> Int32
@_silgen_name("fixture_snapshot_attach")
private func snapshotAttach(_ snapshot: OpaquePointer) -> Int32
@_silgen_name("fixture_snapshot_free")
private func snapshotFree(_ snapshot: OpaquePointer)

private enum FixtureSnapshotFailure: Error { case io, capture(Int32), image_hash_mismatch, probe, attach }
private func fixtureSnapshot(_ releaseFD: Int32, _ catalog: ToolsCatalog) throws {
    let fd = openat(releaseFD, "tools.raw", O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
    guard fd >= 0 else { throw FixtureSnapshotFailure.io }
    defer { close(fd) }
    func decode(_ hex: String) -> [UInt8] {
        stride(from: 0, to: hex.utf8.count, by: 2).map { offset in
            let a = hex.index(hex.startIndex, offsetBy: offset)
            return UInt8(hex[a..<hex.index(a, offsetBy: 2)], radix: 16)!
        }
    }
    let hashes = decode(catalog.image.sha256) + catalog.files.flatMap { decode($0.sha256) }
    var snapshot: OpaquePointer?
    let result = catalog.release.withCString { release in
        hashes.withUnsafeBufferPointer { snapshotCapture(fd, catalog.image.size, release, $0.baseAddress!, &snapshot) }
    }
    if result == 4 { throw FixtureSnapshotFailure.image_hash_mismatch }
    guard result == 0, let snapshot else { throw FixtureSnapshotFailure.capture(result) }
    var owned = true
    defer { if owned { snapshotFree(snapshot) } }
    var bytes = [UInt8](repeating: 0, count: Int(catalog.image.size))
    let n = bytes.withUnsafeMutableBytes { pread(fd, $0.baseAddress!, $0.count, 0) }
    guard n == bytes.count else { throw FixtureSnapshotFailure.io }
    guard bytes.withUnsafeBufferPointer({ snapshotProbe(snapshot, $0.baseAddress!, $0.count) }) == 0 else { throw FixtureSnapshotFailure.probe }
    owned = false
    guard snapshotAttach(snapshot) == 0 else { throw FixtureSnapshotFailure.attach }
}
