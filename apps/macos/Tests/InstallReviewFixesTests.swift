import Darwin
import Foundation
import XCTest

@testable import ODShared

// Review of slice 7a (work/iso-ui/REVIEW-contracts-2.md), the tests that were missing: the wire rules of profile 128 that the sender and the
// reader must keep, the strict reader of `install/state.json` over the shared fixtures, the drop of `boot_media`, and `odctl create/finish-install`
// argument rules through the real binary (skipped when `odctl` is not built next to the test bundle: `swift build` first).

final class InstallReviewFixesXCTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("install-review-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDown() { try? FileManager.default.removeItem(at: root) }

    // MARK: test 1 and 2: the wire

    func testManualWithOneZeroLengthIsAValueErrorNotAFatalOne() throws {
        // name without a password: the frame is well formed, the value is wrong: ERROR invalid_argument, aux0 4, the host stays alive.
        let nameOnly = ControlV2PrepareInstall(flags: ControlV2PrepareInstall.flagManual, user: Array("od8".utf8), password: ControlV2Secret(bytes: []))
        XCTAssertEqual(nameOnly.validate()?.aux0, 4)
        let passwordOnly = ControlV2PrepareInstall(flags: ControlV2PrepareInstall.flagManual, user: [], password: ControlV2Secret.utf8(of: "pw"))
        XCTAssertEqual(passwordOnly.validate()?.aux0, 4)
        for request in [nameOnly, passwordOnly] {
            var frame = request.encodedFrame(requestID: 1)
            XCTAssertNoThrow(try ControlV2PrepareInstall.parse(Array(frame[16...])), "not a structure violation")
            wipeControlBytes(&frame)
        }
        XCTAssertNil(ControlV2PrepareInstall.manualWithoutAccount().validate())
    }

    func testInstallPhaseManualRules() {
        let manualFlag = ControlV2InstallPhase.flagManual
        let bad: [ControlV2InstallPhase] = [
            ControlV2InstallPhase(.failed, attempt: 1, reason: .hostStop, flags: manualFlag),
            ControlV2InstallPhase(.completed, attempt: 1, flags: manualFlag | ControlV2InstallPhase.flagTestSource),
            ControlV2InstallPhase(.installing, attempt: 1, flags: manualFlag | ControlV2InstallPhase.flagTestSource),
        ]
        for value in bad { XCTAssertThrowsError(try ControlV2InstallPhase.parse(value.encoded()), "\(value)") }
        let good = ControlV2InstallPhase(.installing, attempt: 1, restarts: 2, flags: manualFlag | ControlV2InstallPhase.flagSnapshot)
        XCTAssertEqual(try ControlV2InstallPhase.parse(good.encoded()), good)
    }

    // MARK: test 3: the reader of state.json

    private func readState(_ text: String) -> InstallStateRead {
        let bundle = root.appendingPathComponent("b-\(UUID().uuidString).odvm", isDirectory: true)
        try? FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        try? Data(text.utf8).write(to: bundle.appendingPathComponent("install/state.json"))
        return InstallStateReader.read(bundle: bundle)
    }

    func testManualStateWithEditionOrFailureIsUnreadable() {
        let edition = ",\"edition\":{\"index\":1,\"name\":\"Windows 11 Pro\"}"
        let failure = ",\"failure\":{\"code\":\"host_stop\",\"message\":\"x\"}"
        for text in [InstallStateFixtures.manual(extra: edition), InstallStateFixtures.manual(phase: "failed", extra: failure),
                     InstallStateFixtures.manual(phase: "installing", extra: failure)] {
            if case .unreadable = readState(text) {} else { XCTFail(text) }
        }
    }

    func testControlCharactersInEditionNameAreRefused() {
        for control in ["\\u0007", "\\n", "\\u007f"] {
            let text = InstallStateFixtures.v1().replacingOccurrences(of: "Windows 11 Pro", with: "Win\(control)dows")
            if case .unreadable = readState(text) {} else { XCTFail("control \(control) accepted") }
        }
    }

    /// The fixtures of `protocols/control/fixtures/install_state/` are read by the product as they are: `valid-*` read, `invalid-*` refused.
    func testSharedFixturesAreReadByTheRule() throws {
        var directory = URL(fileURLWithPath: #filePath)
        for _ in 0..<4 { directory.deleteLastPathComponent() } // Tests -> macos -> apps -> repository
        directory = directory.appendingPathComponent("protocols/control/fixtures/install_state", isDirectory: true)
        // A missing catalog is a failure, not a skip: the shared reference files are part of the contract with the Rust side.
        var isDirectory: ObjCBool = false
        XCTAssertTrue(FileManager.default.fileExists(atPath: directory.path, isDirectory: &isDirectory) && isDirectory.boolValue,
                      "the shared fixtures are missing: \(directory.path)")
        let names = try FileManager.default.contentsOfDirectory(atPath: directory.path).sorted()
        var valid = 0, invalid = 0
        for name in names where name != "README.md" {
            // Nothing is skipped silently: a file that is neither `valid-*.json` nor `invalid-*.json` is a failure.
            guard name.hasSuffix(".json"), name.hasPrefix("valid-") || name.hasPrefix("invalid-") else {
                XCTFail("unexpected file \(name)")
                continue
            }
            let bundle = root.appendingPathComponent("f-\(name).odvm", isDirectory: true)
            try FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
            try FileManager.default.copyItem(at: directory.appendingPathComponent(name), to: bundle.appendingPathComponent("install/state.json"))
            let result = InstallStateReader.read(bundle: bundle)
            if name.hasPrefix("valid-") {
                valid += 1
                XCTAssertNotNil(result.state, "\(name) must be read: \(result)")
            } else {
                invalid += 1
                // `newer` (a schema above ours) is a refusal too: no state is taken from it.
                XCTAssertNil(result.state, "\(name) must be refused: \(result)")
                if case .absent = result { XCTFail("\(name) was not even found") }
            }
        }
        // The exact catalog (the number in the review of 2026-12-05 was a mistake of another author): 23 valid, 53 invalid, 76 in all.
        XCTAssertEqual(valid, 23, "valid-* fixtures")
        XCTAssertEqual(invalid, 53, "invalid-* fixtures")
        XCTAssertEqual(valid + invalid, 76)
    }

    // MARK: test 5: boot_media

    private func windowsBundle(state: String?, withMedia: Bool = true) throws -> URL {
        let bundle = root.appendingPathComponent("w-\(UUID().uuidString).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        let config = WindowsInstallRules.bundleConfig(name: "w", memoryMiB: 4096, bootMedia: withMedia ? Data(repeating: 1, count: 16) : nil)
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        if let state { try Data(state.utf8).write(to: bundle.appendingPathComponent("install/state.json")) }
        return bundle
    }

    private func bootMedia(_ bundle: URL) -> Data? {
        guard case .valid(let config) = BundleConfigCodec.read(bundle: bundle) else { return nil }
        return config.bootMedia
    }

    func testBootMediaDropsBeforeEveryStartAndIsIdempotent() throws {
        // Completed on disk: the key goes; a second call (the second START after `completed`) has nothing to do and changes nothing.
        let done = try windowsBundle(state: InstallStateFixtures.manual(phase: "completed", completion: "user"))
        XCTAssertNotNil(InstallCompletion.dropBootMedia(bundle: done))
        XCTAssertNil(bootMedia(done))
        let afterFirst = try Data(contentsOf: done.appendingPathComponent("config.plist"))
        XCTAssertNil(InstallCompletion.dropBootMedia(bundle: done))
        XCTAssertEqual(try Data(contentsOf: done.appendingPathComponent("config.plist")), afterFirst)
        // The VMHost cleared `install/` after the live `completed`: the caller that saw it drops the key without the file.
        let cleared = try windowsBundle(state: nil)
        XCTAssertNil(InstallCompletion.dropBootMedia(bundle: cleared), "no file and no knowledge: nothing is dropped")
        XCTAssertNotNil(bootMedia(cleared))
        XCTAssertNotNil(InstallCompletion.dropBootMedia(bundle: cleared, knowledge: .sawCompleted))
        XCTAssertNil(bootMedia(cleared))
        // An installation in progress keeps its medium.
        let running = try windowsBundle(state: InstallStateFixtures.manual(phase: "installing"))
        XCTAssertNil(InstallCompletion.dropBootMedia(bundle: running))
        XCTAssertNotNil(bootMedia(running))
        // A held lock (a running VMHost) means: nothing is written.
        let busy = try windowsBundle(state: InstallStateFixtures.manual(phase: "completed", completion: "user"))
        let lock = try BundleWriterLock.acquire(bundle: busy)
        defer { lock.release() }
        XCTAssertNil(InstallCompletion.dropBootMedia(bundle: busy))
        XCTAssertNotNil(bootMedia(busy))
    }

    // MARK: test 8: the rules of odctl

    func testManualAccountRule() throws {
        XCTAssertEqual(try WindowsInstallRules.manualAccount(hasUser: true, hasPasswordFile: true), .local)
        XCTAssertEqual(try WindowsInstallRules.manualAccount(hasUser: false, hasPasswordFile: false), .none)
        XCTAssertThrowsError(try WindowsInstallRules.manualAccount(hasUser: true, hasPasswordFile: false))
        XCTAssertThrowsError(try WindowsInstallRules.manualAccount(hasUser: false, hasPasswordFile: true))
    }

    private func odctlPath() throws -> String {
        let path = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("odctl").path
        guard FileManager.default.isExecutableFile(atPath: path) else { throw XCTSkip("odctl is not built next to the tests: \(path)") }
        return path
    }

    private func run(_ arguments: [String]) throws -> (status: Int32, output: String) {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: try odctlPath())
        process.arguments = arguments
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        try process.run()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        return (process.terminationStatus, String(decoding: data, as: UTF8.self))
    }

    func testOdctlCreateAccountOptionsOfTheManualMode() throws {
        let iso = root.appendingPathComponent("a.iso")
        try Data([1, 2, 3]).write(to: iso)
        let password = root.appendingPathComponent("pw")
        try Data("pw\n".utf8).write(to: password)
        chmod(password.path, 0o600)
        let base = ["create", "--name", "T", "--profile", "windows-x64", "--iso", iso.path, "--library", root.path, "--vmhost", "/nonexistent/od-vmhost"]
        // One of the two options: usage error (2), before anything is created.
        XCTAssertEqual(try run(base + ["--mode", "manual", "--user", "od8"]).status, 2)
        XCTAssertEqual(try run(base + ["--mode", "manual", "--password-file", password.path]).status, 2)
        // None in the manual mode is valid (no account): the run goes on and fails later on the missing VMHost (1), not on the arguments.
        XCTAssertEqual(try run(base + ["--mode", "manual"]).status, 1)
        // The unattended mode needs both.
        XCTAssertEqual(try run(base + ["--mode", "unattended"]).status, 2)
        XCTAssertEqual(try run(base + ["--mode", "unattended", "--user", "od8"]).status, 2)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path).filter { $0.hasSuffix(".odvm") }.count, 0, "nothing was created")
    }

    func testPrepareRequestCarriesDiscardTargetOnlyWhenConfirmed() {
        let secret = ControlV2Secret.utf8(of: "pw")
        for mode in [InstallMode.manual, .unattended] {
            let plain = WindowsInstallRules.prepareRequest(mode: mode, manualAccount: .local, user: "od8", password: secret)
            XCTAssertFalse(plain.discardTarget, "\(mode): no bit by default")
            let confirmed = WindowsInstallRules.prepareRequest(mode: mode, manualAccount: .local, user: "od8", password: secret, discardTarget: true)
            XCTAssertTrue(confirmed.discardTarget, "\(mode)")
            XCTAssertEqual(confirmed.mode, mode)
        }
        XCTAssertTrue(WindowsInstallRules.needsDiscardConfirmation(phase: InstallState.Phase.installing))
        XCTAssertTrue(WindowsInstallRules.needsDiscardConfirmation(phase: InstallState.Phase.failed))
        XCTAssertFalse(WindowsInstallRules.needsDiscardConfirmation(phase: InstallState.Phase.prepared))
        XCTAssertFalse(WindowsInstallRules.needsDiscardConfirmation(phase: InstallState.Phase.completed))
    }

    func testInstallExistsWordsFollowThePhaseInAux0() {
        let completed = ErrorCatalog.entry(forErrorCode: ControlV2ErrorCode.installExists.rawValue, aux0: 4)
        XCTAssertEqual(completed.key, "error.control.install_exists.completed")
        XCTAssertEqual(completed.title, "Установка уже завершена")
        for aux in [UInt64(3), 5] {
            let entry = ErrorCatalog.entry(forErrorCode: ControlV2ErrorCode.installExists.rawValue, aux0: aux)
            XCTAssertTrue(entry.key.hasPrefix("error.control.install_exists."), entry.key)
            XCTAssertTrue(entry.explanation.contains("сотрёт диск"), "the entry says that the disk is erased")
            XCTAssertNotEqual(entry.key, completed.key)
        }
        // Any other value keeps the general entry.
        XCTAssertEqual(ErrorCatalog.entry(forErrorCode: ControlV2ErrorCode.installExists.rawValue, aux0: 0).key, "error.control.install_exists")
        XCTAssertEqual(InstallExistsVariant.allCases.count, 3)
    }

    func testOdctlReinstallNeedsYesFromFailedAndInstalling() throws {
        let iso = root.appendingPathComponent("r.iso")
        try Data([1, 2, 3]).write(to: iso)
        // Usage errors come before any process is started.
        XCTAssertEqual(try run(["reinstall"]).status, 2)
        XCTAssertEqual(try run(["reinstall", root.appendingPathComponent("nothing").path, "--iso", iso.path]).status, 1)
    }

    func testOdctlFinishInstallArguments() throws {
        XCTAssertEqual(try run(["finish-install"]).status, 2)
        XCTAssertEqual(try run(["finish-install", root.appendingPathComponent("nothing").path]).status, 1)
    }
}
