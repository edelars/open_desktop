import Darwin
import Foundation
import XCTest

@testable import ODShared

// `install/state.json` reader (Shared/InstallState.swift): the strict schema 1 (unattended) and schema 2 (the `mode` key, manual mode).
// Run: `swift test --filter InstallStateXCTests` from apps/.

enum InstallStateFixtures {
    static let nonce = String(repeating: "ab", count: 16)
    static let sha = String(repeating: "0f", count: 32)

    static func v1(phase: String = "prepared", extra: String = "") -> String {
        var tail = extra
        if phase == "completed" && !extra.contains("completion") { tail += ",\"completion\":{\"source\":\"payload_marker\"}" }
        if phase == "failed" && !extra.contains("failure") { tail += ",\"failure\":{\"code\":\"host_stop\",\"message\":\"stopped\"}" }
        return "{\"schema_version\":1,\"phase\":\"\(phase)\",\"attempt\":1,\"nonce\":\"\(nonce)\",\"iso\":{\"size_bytes\":10,\"sha256\":\"\(sha)\"},"
            + "\"edition\":{\"index\":1,\"name\":\"Windows 11 Pro\"},\"restarts\":0,\"updated_at\":5\(tail)}"
    }

    static func manual(phase: String = "prepared", completion: String? = nil, extra: String = "") -> String {
        var tail = extra
        if let completion { tail += ",\"completion\":{\"source\":\"\(completion)\"}" }
        return "{\"schema_version\":2,\"mode\":\"manual\",\"phase\":\"\(phase)\",\"attempt\":1,\"iso\":{\"size_bytes\":10,\"sha256\":\"\(sha)\"},"
            + "\"restarts\":0,\"updated_at\":5\(tail)}"
    }
}

final class InstallStateXCTests: XCTestCase {
    private func parse(_ text: String) -> InstallStateRead { InstallStateReader.parse(Data(text.utf8)) }

    private func isUnreadable(_ text: String, _ fragment: String? = nil) -> Bool {
        if case .unreadable(let why) = parse(text) { return fragment.map { why.contains($0) } ?? true }
        return false
    }

    func testSchema1IsStrictAndUnattended() throws {
        for phase in ["prepared", "installing", "completed", "failed"] {
            let state = try XCTUnwrap(parse(InstallStateFixtures.v1(phase: phase)).state, phase)
            XCTAssertEqual(state.phase.rawValue, phase)
            XCTAssertEqual(state.mode, .unattended)
            XCTAssertEqual(state.editionName, "Windows 11 Pro")
        }
        XCTAssertEqual(parse(InstallStateFixtures.v1()).state?.attempt, 1)
        XCTAssertEqual(parse(InstallStateFixtures.v1(phase: "failed")).state?.failure?.code, "host_stop")
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1(extra: ",\"surprise\":1")), "an unknown key is a refusal")
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1(extra: ",\"mode\":\"manual\""), "mode"), "schema 1 has no mode")
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1().replacingOccurrences(of: "\"attempt\":1", with: "\"attempt\":0")))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1().replacingOccurrences(of: InstallStateFixtures.nonce, with: "XYZ"), "nonce"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1().replacingOccurrences(of: "\"phase\":\"prepared\"", with: "\"phase\":\"preparing\""), "phase"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1(phase: "prepared", extra: ",\"completion\":{\"source\":\"payload_marker\"}"), "completion"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1(phase: "completed", extra: ",\"completion\":{\"source\":\"user\"}"), "mode"), "user is a manual source")
        XCTAssertTrue(isUnreadable(InstallStateFixtures.v1(phase: "failed", extra: ",\"failure\":{\"code\":\"nonsense\",\"message\":\"\"}")))
        XCTAssertTrue(isUnreadable("[]"))
        XCTAssertTrue(isUnreadable("{\"phase\":\"prepared\"}", "schema_version"))
        XCTAssertEqual(parse(InstallStateFixtures.v1().replacingOccurrences(of: "\"schema_version\":1", with: "\"schema_version\":3")), .newer)
    }

    func testSchema2ManualModeRules() throws {
        let prepared = try XCTUnwrap(parse(InstallStateFixtures.manual()).state)
        XCTAssertEqual(prepared.mode, .manual)
        XCTAssertEqual(prepared.editionIndex, 0)
        XCTAssertEqual(try XCTUnwrap(parse(InstallStateFixtures.manual(phase: "installing")).state).phase, .installing)
        let done = try XCTUnwrap(parse(InstallStateFixtures.manual(phase: "completed", completion: "user")).state)
        XCTAssertEqual(done.completionSource, .user)
        XCTAssertTrue(isUnreadable(InstallStateFixtures.manual(extra: ",\"nonce\":\"\(InstallStateFixtures.nonce)\""), "nonce"), "no nonce in manual")
        XCTAssertTrue(isUnreadable(InstallStateFixtures.manual(phase: "completed", completion: "payload_marker"), "completion"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.manual(phase: "completed"), "completion"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.manual().replacingOccurrences(of: "\"mode\":\"manual\"", with: "\"mode\":\"auto\""), "mode"))
        XCTAssertTrue(isUnreadable(InstallStateFixtures.manual().replacingOccurrences(of: "\"mode\":\"manual\",", with: ""), "mode"), "schema 2 needs the mode")
        // An unattended file of schema 2 needs a nonce and an edition.
        let unattended = InstallStateFixtures.v1().replacingOccurrences(of: "\"schema_version\":1", with: "\"schema_version\":2,\"mode\":\"unattended\"")
        XCTAssertEqual(parse(unattended).state?.mode, .unattended)
        XCTAssertTrue(isUnreadable(unattended.replacingOccurrences(of: ",\"nonce\":\"\(InstallStateFixtures.nonce)\"", with: ""), "nonce"))
        XCTAssertEqual(parse(InstallStateFixtures.manual().replacingOccurrences(of: "\"schema_version\":2", with: "\"schema_version\":3")), .newer)
    }

    func testAnInstallingFileWithAFreeLockIsFailedOnlyForTheUnattendedMode() throws {
        let unattended = try XCTUnwrap(parse(InstallStateFixtures.v1(phase: "installing")).state)
        let effective = InstallStateReader.effective(unattended, lockFree: true)
        XCTAssertEqual(effective.phase, .failed)
        XCTAssertEqual(effective.failure?.code, "runner_exited")
        XCTAssertEqual(InstallStateReader.effective(unattended, lockFree: false).phase, .installing)
        let manual = try XCTUnwrap(parse(InstallStateFixtures.manual(phase: "installing")).state)
        XCTAssertEqual(InstallStateReader.effective(manual, lockFree: true).phase, .installing, "a manual installation is resumable")
    }

    func testReadingTheFileIsReadOnlyAndDoesNotFollowALink() throws {
        let bundle = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("is-\(UUID().uuidString).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: bundle) }
        XCTAssertEqual(InstallStateReader.read(bundle: bundle.appendingPathComponent("nothing")), .absent)
        XCTAssertEqual(InstallStateReader.read(bundle: bundle), .absent)
        let file = bundle.appendingPathComponent("install/state.json")
        try Data(InstallStateFixtures.v1().utf8).write(to: file)
        XCTAssertNotNil(InstallStateReader.read(bundle: bundle).state)
        let before = try Data(contentsOf: file)
        _ = InstallStateReader.readEffective(bundle: bundle)
        XCTAssertEqual(try Data(contentsOf: file), before, "the reader never writes")
        try FileManager.default.removeItem(at: file)
        let outside = bundle.appendingPathComponent("outside.json")
        try Data(InstallStateFixtures.v1().utf8).write(to: outside)
        symlink(outside.path, file.path)
        XCTAssertTrue(isUnreadableRead(bundle), "a link is not followed")
        try FileManager.default.removeItem(at: file)
        try Data(repeating: 0x20, count: 70_000).write(to: file)
        XCTAssertTrue(isUnreadableRead(bundle), "larger than 64 KiB")
    }

    private func isUnreadableRead(_ bundle: URL) -> Bool {
        if case .unreadable = InstallStateReader.read(bundle: bundle) { return true }
        return false
    }
}
