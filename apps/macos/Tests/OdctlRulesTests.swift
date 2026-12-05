import Darwin
import Foundation
import XCTest

@testable import ODShared

// The pure rules of `odctl` (S11-13 review): the script grammar, the name of a bundle directory and the deletion of the files of a bundle.
// They live in `ODShared/OdctlRules.swift`; the `odctl` target is an executable and is not reachable from here.

final class OdctlScriptTests: XCTestCase {
    private func failure(_ text: String) -> ScriptError? {
        do {
            _ = try parseScript(text)
            return nil
        } catch {
            return error as? ScriptError
        }
    }

    func testLifecycleScript() throws {
        let lines = try parseScript("# test-only\nstart\nwait running\npause  # comment\nwait paused 5000\nresume\nsleep 0\nquery\nstop\n")
        XCTAssertEqual(lines.map(\.number), [2, 3, 4, 5, 6, 7, 8, 9])
        XCTAssertEqual(lines.map(\.command), [
            .start, .wait(state: .running, timeoutMs: ScriptLimits.defaultWaitMs), .pause, .wait(state: .paused, timeoutMs: 5000), .resume,
            .sleep(ms: 0), .query, .stop,
        ])
        XCTAssertEqual(lines[3].text, "wait paused 5000")
    }

    func testCarriageReturnsAndTabs() throws {
        let lines = try parseScript("start\r\n\twait\trunning  \r\nstop\r\n")
        XCTAssertEqual(lines.map(\.text), ["start", "wait running", "stop"])
    }

    func testMistakesNameTheLine() {
        XCTAssertEqual(failure("start\nwait flying")?.line, 2)
        XCTAssertEqual(failure("start\nfly")?.line, 2)
        XCTAssertEqual(failure("start now")?.line, 1)
        XCTAssertEqual(failure("wait")?.line, 1)
        XCTAssertEqual(failure("wait running 0")?.line, 1)
        XCTAssertEqual(failure("wait running 600001")?.line, 1)
        XCTAssertEqual(failure("wait running 1x")?.line, 1)
        XCTAssertEqual(failure("sleep -1")?.line, 1)
        XCTAssertEqual(failure("sleep 600001")?.line, 1)
        XCTAssertEqual(failure("START")?.line, 1, "the case is lower")
    }

    func testNothingAfterStop() {
        XCTAssertEqual(failure("stop\nstart")?.line, 2)
        XCTAssertEqual(failure("stop\n# only a comment\n\n")?.line, nil)
        XCTAssertNil(failure("start\nstop\n# only a comment\n\n"))
    }

    func testEmptyScript() {
        XCTAssertEqual(failure(""), ScriptError(line: nil, message: "нет ни одной команды"))
        XCTAssertNotNil(failure("# only a comment\n\n   \n"))
    }

    func testLineLimitCountsTheComment() {
        let exact = "start #" + String(repeating: "x", count: ScriptLimits.maxLineBytes - 7)
        XCTAssertEqual(exact.utf8.count, ScriptLimits.maxLineBytes)
        XCTAssertNil(failure(exact))
        XCTAssertEqual(failure(exact + "x")?.line, 1, "a comment after the command counts toward 256 bytes")
        // Bytes, not characters: 129 two-byte characters are 258 bytes.
        XCTAssertEqual(failure("start #" + String(repeating: "я", count: 125))?.line, 1)
        XCTAssertEqual(failure("# " + String(repeating: "x", count: 300) + "\nstart")?.line, 1)
    }

    func testCommandLimit() {
        XCTAssertNil(failure(Array(repeating: "query", count: ScriptLimits.maxCommands).joined(separator: "\n")))
        XCTAssertEqual(failure(Array(repeating: "query", count: ScriptLimits.maxCommands + 1).joined(separator: "\n"))?.line, ScriptLimits.maxCommands + 1)
    }

    func testStateNames() {
        for state in [ControlV2State.stopped, .running, .paused, .shuttingDown, .failed] {
            XCTAssertEqual(parseStateName(stateName(state)), state)
        }
        XCTAssertNil(parseStateName("exited"))
    }
}

final class OdctlBundleNamingTests: XCTestCase {
    func testDirectoryName() {
        XCTAssertEqual(BundleNaming.directoryName(for: "smoke"), "smoke.odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: "Мой Windows"), "Мой Windows.odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: "a/b:c"), "a_b_c.odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: ".hidden"), "_hidden.odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: ".."), "_..odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: "///"), "Machine.odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: ". ."), "_ ..odvm")
        XCTAssertEqual(BundleNaming.directoryName(for: "a\u{01}b\u{7F}"), "a_b_.odvm")
    }
}

final class OdctlBundleRemovalTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory(), isDirectory: true).resolvingSymlinksInPath()
        root = base.appendingPathComponent("odctl-rules-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDown() {
        if let root { try? FileManager.default.removeItem(at: root) }
    }

    /// `<name>.odvm` with a regular `config.plist` (its content does not matter here: the shape is what is checked) and `disks/`.
    @discardableResult
    private func makeBundle(_ name: String = "m.odvm", diskFiles: [String] = []) throws -> URL {
        let bundle = root.appendingPathComponent(name, isDirectory: true)
        let fm = FileManager.default
        try fm.createDirectory(at: bundle.appendingPathComponent("disks", isDirectory: true), withIntermediateDirectories: true)
        try Data("x".utf8).write(to: bundle.appendingPathComponent("config.plist"))
        for file in diskFiles { try Data("disk".utf8).write(to: bundle.appendingPathComponent("disks").appendingPathComponent(file)) }
        return bundle
    }

    private func refusal(_ url: URL, config: BundleConfig? = nil) -> BundleRemovalRefusal? {
        do {
            try BundleRemoval.removeFiles(at: url, config: config)
            return nil
        } catch {
            return error as? BundleRemovalRefusal
        }
    }

    private func configWithDisk() -> BundleConfig {
        var config = BundleConfig(name: "m", machineProfile: .displayTestPattern)
        config.disks = [BundleDisk(location: .inBundle(name: "disk0.img"))]
        return config
    }

    func testRemovesABundleWithoutDisks() throws {
        let bundle = try makeBundle()
        XCTAssertNil(refusal(bundle, config: BundleConfig(name: "m", machineProfile: .displayTestPattern)))
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testRemovesABundleWithUnreadableConfigAndNoDiskFiles() throws {
        let bundle = try makeBundle()
        XCTAssertNil(refusal(bundle, config: nil))
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testMissingDirectoryIsASuccess() {
        XCTAssertNil(refusal(root.appendingPathComponent("gone.odvm", isDirectory: true)))
    }

    func testRefusesALink() throws {
        let bundle = try makeBundle()
        let link = root.appendingPathComponent("link.odvm")
        try FileManager.default.createSymbolicLink(at: link, withDestinationURL: bundle)
        XCTAssertEqual(refusal(link), .notADirectory)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("config.plist").path), "the target is not touched")
        XCTAssertNotNil(try? FileManager.default.destinationOfSymbolicLink(atPath: link.path), "the link stays")
    }

    func testRefusesAFileThatIsNotADirectory() throws {
        let file = root.appendingPathComponent("file.odvm")
        try Data("x".utf8).write(to: file)
        XCTAssertEqual(refusal(file), .notADirectory)
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path))
    }

    func testRefusesADirectoryWithoutTheSuffix() throws {
        let plain = root.appendingPathComponent("Documents", isDirectory: true)
        try FileManager.default.createDirectory(at: plain, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: plain.appendingPathComponent("config.plist"))
        try Data("keep".utf8).write(to: plain.appendingPathComponent("note.txt"))
        XCTAssertEqual(refusal(plain), .notABundle)
        XCTAssertTrue(FileManager.default.fileExists(atPath: plain.appendingPathComponent("note.txt").path))
    }

    func testRefusesOnlyTheSuffixAndNoConfigAndALinkedConfig() throws {
        let onlySuffix = root.appendingPathComponent(".odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: onlySuffix, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: onlySuffix.appendingPathComponent("config.plist"))
        XCTAssertEqual(refusal(onlySuffix), .notABundle)

        let empty = root.appendingPathComponent("empty.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: empty, withIntermediateDirectories: true)
        XCTAssertEqual(refusal(empty), .notABundle)

        let linked = root.appendingPathComponent("linked.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: linked, withIntermediateDirectories: true)
        let elsewhere = root.appendingPathComponent("elsewhere.plist")
        try Data("x".utf8).write(to: elsewhere)
        try FileManager.default.createSymbolicLink(at: linked.appendingPathComponent("config.plist"), withDestinationURL: elsewhere)
        XCTAssertEqual(refusal(linked), .notABundle)
        XCTAssertTrue(FileManager.default.fileExists(atPath: linked.path))
    }

    func testRefusesDotDotAndRoot() throws {
        let bundle = try makeBundle()
        // A path that still ends with `..` (not standardized) or is the root has no `.odvm` name: nothing is deleted.
        XCTAssertEqual(refusal(bundle.appendingPathComponent("..", isDirectory: true)), .notABundle)
        XCTAssertEqual(refusal(URL(fileURLWithPath: "/", isDirectory: true)), .notABundle)
        XCTAssertEqual(refusal(URL(fileURLWithPath: "..", isDirectory: true)), .notABundle)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("config.plist").path))
    }

    func testRefusesTheDisksOfAReadableConfiguration() throws {
        let bundle = try makeBundle(diskFiles: ["disk0.img"])
        XCTAssertEqual(refusal(bundle, config: configWithDisk()), .unsupportedDurability)
        // `disks` in the configuration refuses even when the image file is not there.
        let bare = try makeBundle("bare.odvm")
        XCTAssertEqual(refusal(bare, config: configWithDisk()), .unsupportedDurability)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("disks/disk0.img").path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: bare.path))
    }

    func testRefusesDiskFilesWhenTheConfigurationCannotBeRead() throws {
        let bundle = try makeBundle(diskFiles: ["disk0.img"])
        XCTAssertEqual(refusal(bundle, config: nil), .unsupportedDurability)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("disks/disk0.img").path), "nothing is deleted")
        // A readable configuration without `disks` does not make files of `disks/` deletable either.
        XCTAssertEqual(refusal(bundle, config: BundleConfig(name: "m", machineProfile: .displayTestPattern)), .unsupportedDurability)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("disks/disk0.img").path))
    }

    func testHoldsDiskFiles() throws {
        let empty = try makeBundle("empty.odvm")
        XCTAssertFalse(try BundleRemoval.holdsDiskFiles(at: empty, config: nil))
        XCTAssertTrue(try BundleRemoval.holdsDiskFiles(at: empty, config: configWithDisk()))
        try FileManager.default.removeItem(at: empty.appendingPathComponent("disks"))
        XCTAssertFalse(try BundleRemoval.holdsDiskFiles(at: empty, config: nil), "no disks/ directory")
        let full = try makeBundle("full.odvm", diskFiles: [".hidden"])
        XCTAssertTrue(try BundleRemoval.holdsDiskFiles(at: full, config: nil), "a hidden file is a file")
    }

    func testRefusesABundleWhoseLockIsHeld() throws {
        let bundle = try makeBundle()
        let lock = try BundleWriterLock.acquire(bundle: bundle)
        XCTAssertEqual(refusal(bundle), .inUse)
        XCTAssertTrue(FileManager.default.fileExists(atPath: bundle.appendingPathComponent("config.plist").path), "nothing is deleted")
        lock.release()
        XCTAssertNil(refusal(bundle))
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
    }

    func testTheLockIsReleasedAfterARefusal() throws {
        let bundle = try makeBundle(diskFiles: ["disk0.img"])
        XCTAssertEqual(refusal(bundle), .unsupportedDurability)
        XCTAssertNil(BundleWriterLock.probeFailure(bundle: bundle))
    }
}

// MARK: profile windows-x64 (slice 7a)

final class OdctlWindowsInstallRulesTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory(), isDirectory: true).resolvingSymlinksInPath()
        root = base.appendingPathComponent("odctl-install-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDown() { if let root { try? FileManager.default.removeItem(at: root) } }

    func testWaitPhaseGrammarAndTheDay() throws {
        let lines = try parseScript("start\nwait phase installing\nwait phase completed 3600000\nwait running\n")
        XCTAssertEqual(lines[1].command, .waitPhase(phase: .installing, timeoutMs: 86_400_000), "the default is 24 h")
        XCTAssertEqual(lines[2].command, .waitPhase(phase: .completed, timeoutMs: 3_600_000))
        XCTAssertEqual(lines[3].command, .wait(state: .running, timeoutMs: ScriptLimits.defaultWaitMs), "the ordinary wait is unchanged")
        XCTAssertEqual(ScriptLimits.maxWaitPhaseMs, 86_400_000)
        for text in ["wait phase", "wait phase none", "wait phase done", "wait phase completed 86400001", "wait phase completed 0", "wait phase completed 1 2", "wait phase completed x"] {
            XCTAssertThrowsError(try parseScript(text), text) { XCTAssertTrue($0 is ScriptError) }
        }
        XCTAssertEqual(installPhaseName(.failed), "failed")
        XCTAssertEqual(parseInstallPhaseName("preparing"), .preparing)
        XCTAssertNil(parseInstallPhaseName("Installing"))
    }

    private func password(_ content: String, mode: mode_t = 0o600, name: String = "pw") throws -> String {
        let url = root.appendingPathComponent(name)
        try Data(content.utf8).write(to: url)
        chmod(url.path, mode)
        return url.path
    }

    func testPasswordFileRules() throws {
        func read(_ path: String) -> Result<ControlV2Secret, InstallPasswordFile.Problem> { InstallPasswordFile.read(path: path) }
        func bytes(_ path: String) throws -> [UInt8] { try read(path).get().withBytes { Array($0) } }
        XCTAssertEqual(try bytes(try password("secret\n")), Array("secret".utf8), "one trailing LF is dropped")
        XCTAssertEqual(try bytes(try password("secret\r\n", name: "crlf")), Array("secret".utf8), "one trailing CRLF is dropped")
        XCTAssertEqual(try bytes(try password("secret", name: "bare")), Array("secret".utf8))
        XCTAssertEqual(try bytes(try password(" pa ss ", name: "spaces")), Array(" pa ss ".utf8), "spaces are part of the password")
        for (content, name) in [("", "empty"), ("\n", "newline"), ("a\nb\n", "two"), ("a\r\n\n", "extra"), ("a\rb", "cr")] {
            XCTAssertEqual({ () -> InstallPasswordFile.Problem? in if case .failure(let p) = read((try? password(content, name: name)) ?? "") { return p }; return nil }(), .notOneLine, name)
        }
        // Group and others must not have any bit.
        for mode: mode_t in [0o640, 0o604, 0o660, 0o644, 0o700 | 0o001] {
            let path = try password("secret", mode: mode, name: "m\(mode)")
            guard case .failure(let problem) = read(path), case .permissionsTooOpen = problem else { return XCTFail("mode \(String(mode, radix: 8))") }
        }
        XCTAssertNotNil(try? read(try password("secret", mode: 0o400, name: "ro")).get(), "read-only for the owner is fine")
        // Not a regular file, a link, a missing file, too large.
        XCTAssertEqual({ () -> InstallPasswordFile.Problem? in if case .failure(let p) = read(root.path) { return p }; return nil }(), .notRegularFile)
        let target = try password("secret", name: "target")
        let link = root.appendingPathComponent("link").path
        symlink(target, link)
        XCTAssertEqual({ () -> InstallPasswordFile.Problem? in if case .failure(let p) = read(link) { return p }; return nil }(), .notRegularFile, "a link is refused")
        guard case .failure(.unreadable) = read(root.appendingPathComponent("missing").path) else { return XCTFail("missing") }
        let big = try password(String(repeating: "x", count: 5000), name: "big")
        XCTAssertEqual({ () -> InstallPasswordFile.Problem? in if case .failure(let p) = read(big) { return p }; return nil }(), .tooLarge)
        // The secret has no description and can be wiped.
        let secret = try read(try password("secret", name: "again")).get()
        XCTAssertFalse("\(secret)".contains("secret"))
        secret.wipe()
        XCTAssertTrue(secret.isWiped)
    }

    func testInstallRollbackRemovesInstallAndFirmwareStateOnly() throws {
        let bundle = root.appendingPathComponent("m.odvm", isDirectory: true)
        let fm = FileManager.default
        for dir in ["install", "firmware", "tpm", "disks", "logs"] { try fm.createDirectory(at: bundle.appendingPathComponent(dir), withIntermediateDirectories: true) }
        for file in ["install/media.raw", "install/state.json", "firmware/nvram.bin", "tpm/state.bin", "disks/system.raw", "lock"] {
            try Data("x".utf8).write(to: bundle.appendingPathComponent(file))
        }
        let removed = InstallRollback.removeInstallFiles(bundle: bundle)
        XCTAssertEqual(Set(removed), ["install/", "firmware/nvram.bin", "tpm/state.bin"])
        XCTAssertFalse(fm.fileExists(atPath: bundle.appendingPathComponent("install").path))
        XCTAssertTrue(fm.fileExists(atPath: bundle.appendingPathComponent("disks/system.raw").path), "the disk image stays")
        XCTAssertTrue(fm.fileExists(atPath: bundle.appendingPathComponent("lock").path))
        XCTAssertEqual(InstallRollback.removeInstallFiles(bundle: bundle), [], "nothing to remove the second time")
    }

    func testDeleteWithFilesIsAllowedForTheWindowsProfileButNotForATestDisk() throws {
        func makeBundle(_ name: String) throws -> URL {
            let bundle = root.appendingPathComponent(name, isDirectory: true)
            try FileManager.default.createDirectory(at: bundle.appendingPathComponent("disks"), withIntermediateDirectories: true)
            try Data("x".utf8).write(to: bundle.appendingPathComponent("config.plist"))
            try Data("disk".utf8).write(to: bundle.appendingPathComponent("disks/system.raw"))
            return bundle
        }
        var windows = BundleConfig(name: "w", machineProfile: .windowsX64)
        windows.disks = [BundleDisk(location: .inBundle(name: "system.raw"))]
        let bundle = try makeBundle("w.odvm")
        XCTAssertNoThrow(try BundleRemoval.removeFiles(at: bundle, config: windows))
        XCTAssertFalse(FileManager.default.fileExists(atPath: bundle.path))
        var test = BundleConfig(name: "t", machineProfile: .displayTestPattern)
        test.disks = [BundleDisk(location: .inBundle(name: "system.raw"))]
        let kept = try makeBundle("t.odvm")
        XCTAssertThrowsError(try BundleRemoval.removeFiles(at: kept, config: test)) { XCTAssertEqual($0 as? BundleRemovalRefusal, .unsupportedDurability) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: kept.path))
        // A busy bundle is refused for the profile too.
        let busy = try makeBundle("b.odvm")
        let lock = try BundleWriterLock.acquire(bundle: busy)
        defer { lock.release() }
        XCTAssertThrowsError(try BundleRemoval.removeFiles(at: busy, config: windows)) { XCTAssertEqual($0 as? BundleRemovalRefusal, .inUse) }
    }

    func testBootMediaIsDroppedOnlyAfterCompleted() throws {
        let bundle = root.appendingPathComponent("c.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        var config = BundleConfig(name: "w", machineProfile: .windowsX64)
        config.memoryMiB = 4096
        config.disks = [BundleDisk(location: .inBundle(name: "system.raw"))]
        config.bootMedia = Data(repeating: 1, count: 32)
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        func writeState(_ json: String) throws { try Data(json.utf8).write(to: bundle.appendingPathComponent("install/state.json")) }
        try writeState(InstallStateFixtures.manual(phase: "installing"))
        XCTAssertNil(InstallCompletion.dropBootMediaIfCompleted(bundle: bundle, config: config), "installing keeps the medium")
        try writeState(InstallStateFixtures.manual(phase: "completed", completion: "user"))
        let updated = try XCTUnwrap(InstallCompletion.dropBootMediaIfCompleted(bundle: bundle, config: config))
        XCTAssertNil(updated.bootMedia)
        guard case .valid(let onDisk) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("config.plist") }
        XCTAssertNil(onDisk.bootMedia)
        XCTAssertNil(InstallCompletion.dropBootMediaIfCompleted(bundle: bundle, config: updated), "nothing to do twice")
    }
}
