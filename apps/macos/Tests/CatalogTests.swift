import Darwin
import Foundation
import XCTest
@testable import ODShared
@testable import OpenDesktop

// Tests of Shared/Catalog.swift (S11-06a): the index `Library.plist` of docs/specs/VM_BUNDLE.md section 8. A temporary directory stands
// in for `~/Library/Application Support/OpenDesktop` and `~/Documents/Open Desktop`; the user's real library is never touched.
// Each test injects a temporary index and bundle directory; no test uses the real user library. Run: `swift test --filter CatalogXCTests` from apps/.

final class CatalogXCTests: XCTestCase {
    private var root: URL!
    private var indexURL: URL { root.appendingPathComponent("support/OpenDesktop/Library.plist") }
    private var defaultDirectory: URL { root.appendingPathComponent("Documents/Open Desktop", isDirectory: true) }

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("od-catalog-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: defaultDirectory, withIntermediateDirectories: true)
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: root)
        AtomicReplace.fault = nil
        super.tearDown()
    }

    private func makeCatalog() -> Catalog { Catalog(indexURL: indexURL, defaultDirectory: defaultDirectory) }

    private func makeWindowsBundle(_ name: String) throws -> URL {
        let bundle = defaultDirectory.appendingPathComponent("\(name).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        var config = BundleConfig(name: name, machineProfile: .windowsX64)
        config.memoryMiB = 4096
        config.disks = [BundleDisk(location: .inBundle(name: BundleConfigLimits.windowsDiskName))]
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        return bundle
    }

    private func bookmarkData(for url: URL) throws -> Data {
        try url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
    }

    /// A bundle directory with a valid `config.plist` (written through the product code) and the `lock` file.
    @discardableResult
    private func makeBundle(_ name: String, in directory: URL? = nil, identity: String = UUID().uuidString.lowercased()) throws -> URL {
        let bundle = (directory ?? defaultDirectory).appendingPathComponent("\(name).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle, withIntermediateDirectories: true)
        try BundleConfigStore.write(BundleConfig(name: name, identity: identity), bundle: bundle, mode: .create)
        return bundle
    }

    private func names(_ catalog: Catalog) -> [String] { catalog.entries.map { $0.bundleURL.lastPathComponent } }

    private func indexDictionary() throws -> [String: Any] {
        let object = try PropertyListSerialization.propertyList(from: Data(contentsOf: indexURL), options: [], format: nil)
        return object as! [String: Any]
    }

    private func writeRawIndex(_ root: [String: Any]) throws {
        try FileManager.default.createDirectory(at: indexURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        try PropertyListSerialization.data(fromPropertyList: root, format: .xml, options: 0).write(to: indexURL)
    }

    private func temporaryFiles() throws -> [String] {
        try FileManager.default.contentsOfDirectory(atPath: indexURL.deletingLastPathComponent().path).filter { $0.hasPrefix(".Library.plist.tmp-") }
    }

    // MARK: rebuild (8 item 3)

    func testRebuildFromTheDefaultDirectoryWhenTheIndexIsMissing() throws {
        let c = try makeBundle("C"), a = try makeBundle("A"), b = try makeBundle("B")
        // Not machines: a plain directory, a regular file and a link named `*.odvm` (links are not followed), a nested bundle.
        try FileManager.default.createDirectory(at: defaultDirectory.appendingPathComponent("plain"), withIntermediateDirectories: true)
        try Data().write(to: defaultDirectory.appendingPathComponent("file.odvm"))
        let elsewhere = root.appendingPathComponent("elsewhere.odvm")
        try FileManager.default.createDirectory(at: elsewhere, withIntermediateDirectories: true)
        try FileManager.default.createSymbolicLink(at: defaultDirectory.appendingPathComponent("link.odvm"), withDestinationURL: elsewhere)
        try makeBundle("Nested", in: defaultDirectory.appendingPathComponent("plain"))

        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.indexState, .missing)
        XCTAssertEqual(names(catalog), ["A.odvm", "B.odvm", "C.odvm"], "sorted by name, no recursion, no links")
        XCTAssertEqual(catalog.warnings, [])
        XCTAssertFalse(FileManager.default.fileExists(atPath: indexURL.path), "load() writes nothing")

        XCTAssertTrue(try catalog.save())
        let again = makeCatalog()
        again.load()
        XCTAssertEqual(again.indexState, .loaded)
        XCTAssertEqual(names(again), ["A.odvm", "B.odvm", "C.odvm"])

        // The loss of the index loses no machine: the bundles are where they were.
        try FileManager.default.removeItem(at: indexURL)
        for bundle in [a, b, c] { XCTAssertEqual(BundleConfigCodec.read(bundle: bundle).kind, .valid) }
        let rebuilt = makeCatalog()
        rebuilt.load()
        XCTAssertEqual(names(rebuilt), ["A.odvm", "B.odvm", "C.odvm"])
    }

    func testAMissingDefaultDirectoryIsNotAnError() throws {
        try FileManager.default.removeItem(at: defaultDirectory)
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.entries, [])
        XCTAssertEqual(catalog.warnings, [])
    }

    func testStoppedWindowsMachineCanChangeCpuCountUnderItsBundleLock() throws {
        let bundle = try makeWindowsBundle("Win")
        let catalog = makeCatalog()
        try catalog.add(bundle: bundle)
        let vmhost = VMHostLocation(url: root.appendingPathComponent("od-vmhost"), source: .argument, isExecutable: false)
        let model = LibraryModel(catalog: catalog, vmhost: vmhost)
        model.load()
        let machine = try XCTUnwrap(model.machines.first)
        XCTAssertTrue(machine.allowsVcpuCountEdit)

        let otherProcess = try BundleWriterLock.acquire(bundle: bundle)
        XCTAssertThrowsError(try model.updateVcpuCount(for: machine, to: 4), "a running VMHost or another editor owns the bundle lock")
        guard case .valid(let unchanged) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("config remains valid") }
        XCTAssertEqual(unchanged.vcpuCount, 2)
        otherProcess.release()

        try model.updateVcpuCount(for: machine, to: 4)

        XCTAssertEqual(machine.config?.vcpuCount, 4, "the refreshed library row sees the saved value before the next start")
        guard case .valid(let saved) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("updated config.plist") }
        XCTAssertEqual(saved.vcpuCount, 4)
        XCTAssertEqual(saved.name, "Win")
        XCTAssertEqual(saved.machineProfile, .windowsX64)
    }

    func testTheOrderOfTheIndexIsKeptAndRescanAppendsNewBundlesAtTheEnd() throws {
        let z = try makeBundle("Z"), m = try makeBundle("M")
        let catalog = makeCatalog()
        catalog.load()
        _ = try catalog.remove(catalog.entries[0]) // M gone from the list
        _ = try catalog.add(bundle: m) // and added again at the end
        XCTAssertEqual(names(catalog), ["Z.odvm", "M.odvm"])
        try makeBundle("A")
        XCTAssertTrue(try catalog.rescanDefaultDirectory())
        XCTAssertEqual(names(catalog), ["Z.odvm", "M.odvm", "A.odvm"], "found bundles go to the end, the order of the index stays")
        let reloaded = makeCatalog()
        reloaded.load()
        XCTAssertEqual(names(reloaded), ["Z.odvm", "M.odvm", "A.odvm"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: z.path))
    }

    // MARK: invalid bundles do not crash

    func testInvalidBundlesAreListedAndReportedNotDropped() throws {
        let noConfig = defaultDirectory.appendingPathComponent("NoConfig.odvm")
        try FileManager.default.createDirectory(at: noConfig, withIntermediateDirectories: true)
        let broken = defaultDirectory.appendingPathComponent("Broken.odvm")
        try FileManager.default.createDirectory(at: broken, withIntermediateDirectories: true)
        try Data("<plist><dict>".utf8).write(to: broken.appendingPathComponent("config.plist"))
        let newer = defaultDirectory.appendingPathComponent("Newer.odvm")
        try FileManager.default.createDirectory(at: newer, withIntermediateDirectories: true)
        try Data("""
        <?xml version="1.0"?><plist version="1.0"><dict><key>schema_version</key><integer>2</integer></dict></plist>
        """.utf8).write(to: newer.appendingPathComponent("config.plist"))
        try makeBundle("Good")

        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(names(catalog), ["Broken.odvm", "Good.odvm", "NoConfig.odvm", "Newer.odvm"].sorted())
        func kind(_ name: String) -> BundleConfigClass? {
            guard let entry = catalog.entries.first(where: { $0.bundleURL.lastPathComponent == name }),
                  case .config(let state) = catalog.status(of: entry) else { return nil }
            return state.kind
        }
        XCTAssertEqual(kind("Broken.odvm"), .invalid)
        XCTAssertEqual(kind("NoConfig.odvm"), .invalid)
        XCTAssertEqual(kind("Newer.odvm"), .incompatible)
        XCTAssertEqual(kind("Good.odvm"), .valid)
        // Files of the damaged bundles are untouched by the catalog.
        XCTAssertEqual(try Data(contentsOf: broken.appendingPathComponent("config.plist")), Data("<plist><dict>".utf8))
        // A listed bundle that has been moved away is a status, not a crash; `add` of a non-directory is an error and changes nothing.
        let moved = catalog.entries[0]
        try FileManager.default.removeItem(at: moved.bundleURL)
        XCTAssertEqual(catalog.status(of: moved), .directoryMissing)
        XCTAssertThrowsError(try catalog.add(bundle: defaultDirectory.appendingPathComponent("nothing.odvm"))) { error in
            guard case .notADirectory = error as? CatalogError else { return XCTFail("\(error)") }
        }
    }

    // MARK: add and remove

    func testAddAndRemoveChangeTheIndexOnlyAndNeverDeleteFiles() throws {
        let outside = root.appendingPathComponent("Elsewhere", isDirectory: true)
        let first = try makeBundle("First", in: outside), second = try makeBundle("Second", in: outside)
        let catalog = makeCatalog()
        catalog.load()
        guard case .added(let entry, let persisted) = try catalog.add(bundle: first) else { return XCTFail("expected added") }
        XCTAssertTrue(persisted)
        XCTAssertEqual(entry.identityHint, BundleConfigCodec.read(bundle: first).config?.identity)
        _ = try catalog.add(bundle: second)
        XCTAssertEqual(names(catalog), ["First.odvm", "Second.odvm"])
        // The same directory again, also through another spelling of the path, is one entry.
        guard case .alreadyListed = try catalog.add(bundle: first.appendingPathComponent("..").appendingPathComponent("First.odvm")) else {
            return XCTFail("expected alreadyListed")
        }
        XCTAssertEqual(catalog.entries.count, 2)

        XCTAssertTrue(try catalog.remove(catalog.entries[0]))
        XCTAssertEqual(names(catalog), ["Second.odvm"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: first.appendingPathComponent("config.plist").path), "the bundle stays on disk")
        XCTAssertThrowsError(try catalog.remove(entry)) { error in
            guard case .notFound = error as? CatalogError else { return XCTFail("\(error)") }
        }
        let reloaded = makeCatalog()
        reloaded.load()
        XCTAssertEqual(reloaded.indexState, .loaded)
        XCTAssertEqual(names(reloaded), ["Second.odvm"], "a bundle outside the default directory comes back only through the index")
        // The index file: schema 1, a `machines` array, mode 0600 is not required but the directory is created.
        let file = try indexDictionary()
        XCTAssertEqual(file["schema_version"] as? Int, 1)
        XCTAssertEqual((file["machines"] as? [Any])?.count, 1)
    }

    func testAWriteReadsTheFileAgainSoAnotherWritersEntryIsNotLost() throws {
        let a = try makeBundle("A", in: root.appendingPathComponent("o")), b = try makeBundle("B", in: root.appendingPathComponent("o"))
        let one = makeCatalog(), two = makeCatalog()
        one.load()
        two.load()
        _ = try one.add(bundle: a)
        _ = try two.add(bundle: b) // `two` never saw A in memory; the step reads the file first
        XCTAssertEqual(names(two), ["A.odvm", "B.odvm"])
    }

    func testExplicitRemovalOfUniqueOpaqueBookmarkPreservesOtherData() throws {
        let bundle = try makeBundle("Gone")
        let catalog = makeCatalog()
        catalog.load()
        let selected = try XCTUnwrap(catalog.entries.first) // copy made before save
        XCTAssertTrue(try catalog.save())
        let stored = try indexDictionary()
        let token = try XCTUnwrap((stored["machines"] as? [[String: Any]])?.first?["bookmark"] as? Data)
        let unrelated: [String: Any] = ["bookmark": Data([1, 2, 3]), "future": "keep"]
        try writeRawIndex(["schema_version": 1, "machines": [["bookmark": token, "unknown": 42], unrelated], "futureRoot": "keep"])
        try FileManager.default.removeItem(at: bundle)
        var called = false
        XCTAssertThrowsError(try catalog.remove(selected, deleteFiles: true) { called = true }) {
            XCTAssertEqual($0 as? CatalogError, .unresolvedBookmarkFiles)
        }
        XCTAssertFalse(called)
        XCTAssertTrue(try catalog.remove(selected))
        let after = try indexDictionary()
        XCTAssertEqual(after["futureRoot"] as? String, "keep")
        let machines = try XCTUnwrap(after["machines"] as? [[String: Any]])
        XCTAssertEqual(machines.count, 1)
        XCTAssertEqual(machines.first?["future"] as? String, "keep")
        XCTAssertEqual(machines.first?["bookmark"] as? Data, Data([1, 2, 3]))
    }

    func testRenewedBookmarkUpdatesOriginalSelectionAfterSuccessfulWrite() throws {
        let bundle = try makeBundle("Renew")
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertTrue(try catalog.save())
        let selected = try XCTUnwrap(catalog.entries.first)
        let original = try XCTUnwrap(selected.bookmarkOrigin.bytes)
        // Model the result of resolving a stale bookmark: preserve the source token and replace the bytes to write.
        var renewed = selected
        let renewedBytes = try bundle.bookmarkData(options: [.minimalBookmark], includingResourceValuesForKeys: nil, relativeTo: nil)
        XCTAssertNotEqual(original, renewedBytes)
        renewed.bookmark = renewedBytes
        catalog.slots = [.entry(renewed)]
        try FileManager.default.removeItem(at: indexURL)
        XCTAssertTrue(try catalog.save())
        XCTAssertEqual(selected.bookmarkOrigin.bytes, renewedBytes)
        XCTAssertFalse(original.isEmpty)
        try FileManager.default.removeItem(at: bundle)
        XCTAssertTrue(try catalog.remove(selected))
        XCTAssertEqual((try indexDictionary()["machines"] as? [Any])?.count, 0)
    }

    func testOriginStaysUnchangedWhenAtomicReplacementFails() throws {
        let bundle = try makeBundle("Fault")
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertTrue(try catalog.save())
        let selected = try XCTUnwrap(catalog.entries.first)
        let original = try XCTUnwrap(selected.bookmarkOrigin.bytes)
        let renewedBytes = try bundle.bookmarkData(options: [.minimalBookmark], includingResourceValuesForKeys: nil, relativeTo: nil)
        XCTAssertNotEqual(original, renewedBytes)
        var renewed = selected
        renewed.bookmark = renewedBytes
        catalog.slots = [.entry(renewed)]
        try FileManager.default.removeItem(at: indexURL)
        AtomicReplace.fault = .beforeRename
        XCTAssertThrowsError(try catalog.save()) { XCTAssertEqual($0 as? CatalogError, .io(EIO)) }
        AtomicReplace.fault = nil
        XCTAssertEqual(selected.bookmarkOrigin.bytes, original)
        XCTAssertFalse(FileManager.default.fileExists(atPath: indexURL.path))
        XCTAssertTrue(try catalog.save())
        XCTAssertEqual(selected.bookmarkOrigin.bytes, renewedBytes)
    }

    func testOpaqueRemovalRejectsDuplicateOrChangedBookmark() throws {
        let bundle = try makeBundle("Gone")
        let catalog = makeCatalog()
        catalog.load()
        let selected = try XCTUnwrap(catalog.entries.first)
        XCTAssertTrue(try catalog.save())
        let token = try XCTUnwrap((try indexDictionary()["machines"] as? [[String: Any]])?.first?["bookmark"] as? Data)
        try FileManager.default.removeItem(at: bundle)
        for records in [[["bookmark": token], ["bookmark": token]], [["bookmark": Data([9, 8, 7])]]] {
            try writeRawIndex(["schema_version": 1, "machines": records])
            let before = try Data(contentsOf: indexURL)
            XCTAssertThrowsError(try catalog.remove(selected)) { XCTAssertEqual($0 as? CatalogError, .notFound(selected.id)) }
            XCTAssertEqual(try Data(contentsOf: indexURL), before)
            XCTAssertEqual(catalog.entries.count, 1)
        }
        try FileManager.default.removeItem(at: indexURL)
        XCTAssertThrowsError(try catalog.remove(selected)) { XCTAssertEqual($0 as? CatalogError, .notFound(selected.id)) }
        XCTAssertFalse(FileManager.default.fileExists(atPath: indexURL.path))
    }

    // MARK: atomic write (8 item 2, 5.2)

    func testIndexWriteIsAtomicAndLeavesNoTemporaryFile() throws {
        let a = try makeBundle("A"), b = try makeBundle("B")
        let catalog = makeCatalog()
        catalog.load()
        _ = try catalog.add(bundle: a)
        XCTAssertEqual(try temporaryFiles(), [])
        let before = try Data(contentsOf: indexURL)

        // A stop between the end of the temporary file and `rename`: the old index stays, our temporary file is removed.
        AtomicReplace.fault = .beforeRename
        XCTAssertThrowsError(try catalog.add(bundle: b)) { error in
            XCTAssertEqual(error as? CatalogError, .io(EIO))
        }
        AtomicReplace.fault = nil
        XCTAssertEqual(try Data(contentsOf: indexURL), before)
        XCTAssertEqual(try temporaryFiles(), [])

        // A temporary file of someone else is not deleted automatically: there is no lock on Library.plist (8 item 2).
        let foreign = indexURL.deletingLastPathComponent().appendingPathComponent(".Library.plist.tmp-foreign01")
        try Data("other writer".utf8).write(to: foreign)
        _ = try catalog.add(bundle: b)
        XCTAssertEqual(try temporaryFiles(), [".Library.plist.tmp-foreign01"])
        XCTAssertEqual(try String(contentsOf: foreign, encoding: .utf8), "other writer")
        var info = stat()
        XCTAssertEqual(stat(indexURL.path, &info), 0)
        XCTAssertEqual(info.st_mode & 0o777, 0o600)
    }

    // MARK: identity conflicts (8 item 5)

    func testDuplicateIdentityIsAConflictAndNothingIsRemoved() throws {
        let original = try makeBundle("Original", identity: "11111111-2222-4333-8444-555555555555")
        let copy = defaultDirectory.appendingPathComponent("Original copy.odvm")
        try FileManager.default.copyItem(at: original, to: copy)
        try makeBundle("Other")
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(names(catalog), ["Original copy.odvm", "Original.odvm", "Other.odvm"])
        let conflicts = catalog.identityConflicts
        XCTAssertEqual(conflicts.count, 1)
        XCTAssertEqual(conflicts[0].identity, "11111111-2222-4333-8444-555555555555")
        XCTAssertEqual(conflicts[0].entries.map { $0.bundleURL.lastPathComponent }, ["Original copy.odvm", "Original.odvm"])
        // Adding a third path to the same identity adds it (a conflict is shown, not refused or merged).
        let third = try makeBundle("Third", in: root.appendingPathComponent("o"), identity: "11111111-2222-4333-8444-555555555555")
        guard case .added = try catalog.add(bundle: third) else { return XCTFail("expected added") }
        XCTAssertEqual(catalog.identityConflicts[0].entries.count, 3)
        XCTAssertTrue(FileManager.default.fileExists(atPath: copy.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: original.path))
        // The hint does not decide whether an entry is shown: removing one entry leaves the others.
        _ = try catalog.remove(catalog.entries[0])
        XCTAssertEqual(catalog.identityConflicts[0].entries.count, 2)
    }

    // MARK: damaged and newer index (8 item 1)

    func testANewerIndexIsNeverRewritten() throws {
        let bundle = try makeBundle("A")
        let outside = try makeBundle("Outside", in: root.appendingPathComponent("o"))
        try writeRawIndex(["schema_version": 2, "machines": [["path": outside.path]], "x_future": "kept"])
        let before = try Data(contentsOf: indexURL)
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.indexState, .newerVersion(2))
        XCTAssertEqual(catalog.warnings, [.indexNewerVersion(2)])
        XCTAssertFalse(catalog.canPersist)
        // Only the scan (b): the entry of the newer file is not trusted, the bundle outside the default directory is not shown.
        XCTAssertEqual(names(catalog), ["A.odvm"])
        guard case .added(_, let persisted) = try catalog.add(bundle: outside) else { return XCTFail("expected added") }
        XCTAssertFalse(persisted, "the change lives for this run only")
        XCTAssertEqual(names(catalog), ["A.odvm", "Outside.odvm"])
        XCTAssertEqual(try Data(contentsOf: indexURL), before, "the file is neither replaced nor copied")
        XCTAssertFalse(try catalog.save())
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: indexURL.deletingLastPathComponent().path), ["Library.plist"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testADamagedIndexIsReplacedOnlyAfterACopyAndFilesStay() throws {
        let bundle = try makeBundle("A")
        try FileManager.default.createDirectory(at: indexURL.deletingLastPathComponent(), withIntermediateDirectories: true)
        let garbage = Data("this is not a plist".utf8)
        try garbage.write(to: indexURL)
        let catalog = makeCatalog()
        catalog.load()
        guard case .corrupt = catalog.indexState else { return XCTFail("expected corrupt, got \(catalog.indexState)") }
        XCTAssertEqual(catalog.warnings.count, 1)
        XCTAssertEqual(names(catalog), ["A.odvm"], "rebuilt by scanning")
        XCTAssertEqual(try Data(contentsOf: indexURL), garbage, "load() does not touch the file")
        XCTAssertTrue(try catalog.save())
        let copies = try FileManager.default.contentsOfDirectory(atPath: indexURL.deletingLastPathComponent().path).filter { $0.hasPrefix("Library.plist.corrupt-") }
        XCTAssertEqual(copies.count, 1)
        XCTAssertEqual(try Data(contentsOf: indexURL.deletingLastPathComponent().appendingPathComponent(copies[0])), garbage)
        let reloaded = makeCatalog()
        reloaded.load()
        XCTAssertEqual(reloaded.indexState, .loaded)
        XCTAssertEqual(names(reloaded), ["A.odvm"])
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testEveryFileLevelViolationMeansCorrupt() throws {
        let cases: [(String, Data)] = [
            ("root not a dict", try PropertyListSerialization.data(fromPropertyList: [1, 2], format: .xml, options: 0)),
            ("no schema_version", try PropertyListSerialization.data(fromPropertyList: ["machines": []], format: .xml, options: 0)),
            ("schema_version string", try PropertyListSerialization.data(fromPropertyList: ["schema_version": "1"], format: .xml, options: 0)),
            ("schema_version 0", try PropertyListSerialization.data(fromPropertyList: ["schema_version": 0], format: .xml, options: 0)),
            ("machines not an array", try PropertyListSerialization.data(fromPropertyList: ["schema_version": 1, "machines": "x"], format: .xml, options: 0)),
            ("1001 elements", try PropertyListSerialization.data(
                fromPropertyList: ["schema_version": 1, "machines": (0..<1001).map { ["path": "/nowhere/\($0).odvm"] }], format: .xml, options: 0)),
            ("over 4 MiB", Data(repeating: 0x20, count: (4 << 20) + 1)),
        ]
        for (label, data) in cases {
            try FileManager.default.createDirectory(at: indexURL.deletingLastPathComponent(), withIntermediateDirectories: true)
            try data.write(to: indexURL)
            let catalog = makeCatalog()
            catalog.load()
            guard case .corrupt = catalog.indexState else { XCTFail("\(label): expected corrupt, got \(catalog.indexState)"); continue }
        }
    }

    func testElementsThatCannotBeShownAreKeptOnRewrite() throws {
        let shown = try makeBundle("Shown", in: root.appendingPathComponent("o"))
        let added = try makeBundle("Added", in: root.appendingPathComponent("o"))
        let bookmarkOnly: [String: Any] = ["bookmark": Data([1, 2, 3]), "x_bm": "future"]
        try writeRawIndex([
            "schema_version": 1, "x_top": ["a": 1],
            "machines": [
                ["path": shown.path, "identity": "not-a-uuid", "x_entry": true] as [String: Any],
                bookmarkOnly,
                "not a dict",
                ["path": 5] as [String: Any],
            ],
        ])
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.indexState, .loaded)
        XCTAssertEqual(names(catalog), ["Shown.odvm"], "the others are skipped in the list")
        XCTAssertEqual(catalog.entries[0].identityHint, BundleConfigCodec.read(bundle: shown).config?.identity, "a bad hint is dropped and filled in")
        _ = try catalog.add(bundle: added)
        let file = try indexDictionary()
        XCTAssertEqual(NSDictionary(dictionary: file["x_top"] as! [String: Any]), ["a": 1] as NSDictionary)
        let machines = file["machines"] as! [Any]
        XCTAssertEqual(machines.count, 5, "skipping is not deleting")
        XCTAssertEqual((machines[0] as! [String: Any])["x_entry"] as? Bool, true)
        XCTAssertEqual(NSDictionary(dictionary: machines[1] as! [String: Any]), bookmarkOnly as NSDictionary)
        XCTAssertEqual(machines[2] as? String, "not a dict")
        XCTAssertEqual((machines[3] as! [String: Any])["path"] as? Int, 5)
        let migrated = machines[0] as! [String: Any]
        XCTAssertNil(migrated["path"], "legacy path is removed after migration")
        XCTAssertNotNil(migrated["bookmark"] as? Data)
        XCTAssertEqual((machines[4] as! [String: Any])["bookmark"] as? Data, catalog.entries.last?.bookmark)
        XCTAssertNil((machines[4] as! [String: Any])["path"], "new entries persist bookmarks rather than paths")
    }

    func testAddedBundlePersistsBookmarkAndReloadResolvesIt() throws {
        let bundle = try makeBundle("Outside", in: root.appendingPathComponent("external"))
        let catalog = makeCatalog()
        catalog.load()
        guard case .added = try catalog.add(bundle: bundle) else { return XCTFail("expected bundle to be added") }

        let machine = try XCTUnwrap((try indexDictionary()["machines"] as? [[String: Any]])?.first)
        XCTAssertNil(machine["path"])
        let storedBookmark = try XCTUnwrap(machine["bookmark"] as? Data)
        XCTAssertFalse(storedBookmark.isEmpty)

        let reloaded = makeCatalog()
        reloaded.load()
        XCTAssertEqual(reloaded.entries.map(\.bundleURL), [bundle.standardizedFileURL])
        XCTAssertEqual(reloaded.entries.first?.bookmark, storedBookmark)
    }

    func testBookmarkEntriesResolveAndLegacyPathMigratesWithoutDroppingUnknownData() throws {
        let one = try makeBundle("One", in: root.appendingPathComponent("o"))
        let two = try makeBundle("Two", in: root.appendingPathComponent("o"))
        let legacy = try makeBundle("Legacy", in: root.appendingPathComponent("o"))
        let added = try makeBundle("Added", in: root.appendingPathComponent("o"))
        let data = try bookmarkData(for: one)
        let invalidBookmark: [String: Any] = ["path": two.path, "bookmark": "not data", "identity": 42, "x_invalid": ["kept": true]]
        try writeRawIndex([
            "schema_version": 1,
            "machines": [
                ["path": two.path, "bookmark": data, "x_one": 1] as [String: Any],
                invalidBookmark,
                ["path": legacy.path, "x_legacy": "kept"] as [String: Any],
            ],
        ])
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(names(catalog), ["One.odvm", "Legacy.odvm"])
        XCTAssertEqual(catalog.entries[0].bookmark, data)
        XCTAssertNotNil(catalog.entries[1].bookmark)
        _ = try catalog.add(bundle: added)
        let machines = try indexDictionary()["machines"] as! [Any]
        let first = machines[0] as! [String: Any]
        XCTAssertEqual(first["bookmark"] as? Data, data)
        XCTAssertNil(first["path"])
        XCTAssertEqual(first["x_one"] as? Int, 1)
        XCTAssertEqual(NSDictionary(dictionary: machines[1] as! [String: Any]), invalidBookmark as NSDictionary,
                       "an invalid bookmark entry is preserved verbatim and cannot fall back to its path")
        let migrated = machines[2] as! [String: Any]
        XCTAssertNotNil(migrated["bookmark"] as? Data)
        XCTAssertNil(migrated["path"])
        XCTAssertEqual(migrated["x_legacy"] as? String, "kept")
        XCTAssertEqual((machines[3] as! [String: Any])["bookmark"] as? Data, catalog.entries.last?.bookmark)
        XCTAssertNil((machines[3] as! [String: Any])["path"])
    }

    func testIdentityHintsSurviveAChangeSoAConflictDoesNotDisappear() throws {
        let identity = "11111111-2222-4333-8444-555555555555"
        let original = try makeBundle("Original", in: root.appendingPathComponent("o"), identity: identity)
        let copy = root.appendingPathComponent("o/Original copy.odvm")
        try FileManager.default.copyItem(at: original, to: copy)
        let other = try makeBundle("Other", in: root.appendingPathComponent("o"))
        // An index of an older run: no hints in the file.
        try writeRawIndex(["schema_version": 1, "machines": [["path": original.path] as [String: Any], ["path": copy.path] as [String: Any]]])
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.identityConflicts.count, 1)
        _ = try catalog.add(bundle: other)
        XCTAssertEqual(catalog.identityConflicts.count, 1, "the fresh read of the file has no hints; they are filled again")
        XCTAssertEqual(catalog.identityConflicts[0].entries.count, 2)
        _ = try catalog.remove(catalog.entries[2])
        XCTAssertEqual(catalog.identityConflicts.count, 1)
        let machines = try indexDictionary()["machines"] as! [Any]
        XCTAssertEqual((machines[0] as! [String: Any])["identity"] as? String, identity)
    }

    // MARK: limit of 1000 entries (8 table and item 3)

    func testTheMergedListNeverExceedsTheLimitAndTheScanWarns() throws {
        for index in 0..<1_005 {
            try FileManager.default.createDirectory(
                at: defaultDirectory.appendingPathComponent(String(format: "M%04d.odvm", index)), withIntermediateDirectories: true)
        }
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.indexState, .missing, "the limit does not make the index damaged")
        XCTAssertEqual(catalog.entries.count, 1_000)
        XCTAssertEqual(catalog.warnings, [.limitReached])
        XCTAssertEqual(catalog.entries.last?.bundleURL.lastPathComponent, "M0999.odvm")
        XCTAssertTrue(try catalog.save())
        let reloaded = makeCatalog()
        reloaded.load()
        XCTAssertEqual(reloaded.indexState, .loaded)
        XCTAssertEqual(reloaded.entries.count, 1_000)
        // Adding to a full library is refused, nothing is written.
        let before = try Data(contentsOf: indexURL)
        let extra = try makeBundle("Extra", in: root.appendingPathComponent("o"))
        XCTAssertThrowsError(try reloaded.add(bundle: extra)) { error in
            XCTAssertEqual(error as? CatalogError, .limitReached)
        }
        XCTAssertEqual(try Data(contentsOf: indexURL), before)
        XCTAssertEqual(reloaded.entries.count, 1_000)
    }

    func testAnIndexWithExactlyThe1000ElementsIsValid() throws {
        let bundle = try makeBundle("Shared", in: root.appendingPathComponent("o"))
        let bookmark = try bookmarkData(for: bundle)
        try writeRawIndex(["schema_version": 1, "machines": (0..<1_000).map { _ in ["bookmark": bookmark] }])
        let catalog = makeCatalog()
        catalog.load()
        XCTAssertEqual(catalog.indexState, .loaded)
        XCTAssertEqual(catalog.entries.count, 1_000)
        XCTAssertEqual(catalog.status(of: catalog.entries[0]), .config(BundleConfigCodec.read(bundle: bundle)))
    }
}
