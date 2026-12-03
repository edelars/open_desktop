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
    let mode = ProcessInfo.processInfo.environment["FIXTURE_SNAPSHOT_MODE"]
    func capture(_ input: Int32, _ output: inout OpaquePointer?) -> Int32 {
        catalog.release.withCString { release in
            hashes.withUnsafeBufferPointer { snapshotCapture(input, catalog.image.size, release, $0.baseAddress!, &output) }
        }
    }
    if mode == "descriptors" {
        let writable = openat(releaseFD, "tools.raw", O_RDWR | O_NOFOLLOW | O_CLOEXEC)
        guard writable >= 0 else { throw FixtureSnapshotFailure.io }
        defer { close(writable) }
        var denied: OpaquePointer?
        guard capture(writable, &denied) == 2, denied == nil,
              capture(releaseFD, &denied) == 3, denied == nil,
              lseek(fd, 512, SEEK_SET) == 512 else { throw FixtureSnapshotFailure.probe }
    }
    var snapshot: OpaquePointer?
    let result = capture(fd, &snapshot)
    if result == 4 { throw FixtureSnapshotFailure.image_hash_mismatch }
    guard result == 0, let snapshot else { throw FixtureSnapshotFailure.capture(result) }
    var owned = true
    defer { if owned { snapshotFree(snapshot) } }
    var bytes = [UInt8](repeating: 0, count: Int(catalog.image.size))
    let n = bytes.withUnsafeMutableBytes { pread(fd, $0.baseAddress!, $0.count, 0) }
    guard n == bytes.count else { throw FixtureSnapshotFailure.io }
    if mode == "mutation" {
        let writable = openat(releaseFD, "tools.raw", O_RDWR | O_NOFOLLOW | O_CLOEXEC)
        guard writable >= 0 else { throw FixtureSnapshotFailure.io }
        defer { close(writable) }
        guard renameat(releaseFD, "tools.raw", releaseFD, "old.raw") == 0 else { throw FixtureSnapshotFailure.io }
        let replacement = openat(releaseFD, "tools.raw", O_WRONLY | O_CREAT | O_EXCL, 0o600)
        guard replacement >= 0 else { throw FixtureSnapshotFailure.io }
        var changed: UInt8 = bytes[0] ^ 0xff
        let wroteReplacement = write(replacement, &changed, 1)
        close(replacement)
        guard wroteReplacement == 1, pwrite(writable, &changed, 1, 0) == 1 else { throw FixtureSnapshotFailure.io }
    }
    guard bytes.withUnsafeBufferPointer({ snapshotProbe(snapshot, $0.baseAddress!, $0.count) }) == 0 else { throw FixtureSnapshotFailure.probe }
    owned = false
    guard snapshotAttach(snapshot) == 0 else { throw FixtureSnapshotFailure.attach }
}
