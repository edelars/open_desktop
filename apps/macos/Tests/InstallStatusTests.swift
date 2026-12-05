import Foundation
import ODDisplay
import ODLocalization
@testable import ODShared
import XCTest
@testable import OpenDesktop

// The library and window side of the Windows installation (Sources/App/InstallStatus.swift, MachineController, MachineWindowModel): the row
// status from `install/state.json`, the phase badge from `INSTALL_PHASE`, the offers "Повторить установку" and "Завершить установку", the
// removal of `boot_media` after `completed`. No window and no process.

final class InstallStatusXCTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("install-status-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDown() { try? FileManager.default.removeItem(at: root) }

    private func text(_ key: String) -> String { AppLocalization.string(key, defaultValue: "") }

    private func machine(state: String?, profile: MachineProfile = .windowsX64) throws -> (MachineController, URL) {
        let bundle = root.appendingPathComponent("M-\(UUID().uuidString).odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: bundle.appendingPathComponent("install"), withIntermediateDirectories: true)
        var config = BundleConfig(name: "M", machineProfile: profile)
        if profile == .windowsX64 {
            config.memoryMiB = 4096
            config.disks = [BundleDisk(location: .inBundle(name: "system.raw"))]
            config.bootMedia = Data(repeating: 1, count: 32)
        }
        try BundleConfigStore.write(config, bundle: bundle, mode: .create)
        if let state { try Data(state.utf8).write(to: bundle.appendingPathComponent("install/state.json")) }
        let location = VMHostLocation(url: URL(fileURLWithPath: "/fake/od-vmhost"), source: .argument, isExecutable: true)
        let controller = MachineController(
            entry: CatalogEntry(bundleURL: bundle), status: .config(BundleConfigCodec.read(bundle: bundle)), vmhost: location)
        return (controller, bundle)
    }

    func testRowStatusFollowsTheFile() throws {
        XCTAssertNil(try machine(state: nil).0.installStatus, "no state.json: nothing to say")
        XCTAssertNil(try machine(state: nil, profile: .displayTestPattern).0.installStatus)
        XCTAssertEqual(try machine(state: InstallStateFixtures.v1()).0.installStatus, .prepared)
        // `installing` without a holder of the lock reads as failed / runner_exited (the unattended rule).
        let dead = try machine(state: InstallStateFixtures.v1(phase: "installing")).0
        XCTAssertEqual(dead.installStatus, .failed(code: "runner_exited", message: "The installation process is gone."))
        XCTAssertEqual(try machine(state: InstallStateFixtures.v1(phase: "completed")).0.installStatus, .installed)
        XCTAssertEqual(try machine(state: InstallStateFixtures.v1(phase: "failed")).0.installStatus, .failed(code: "host_stop", message: "stopped"))
        XCTAssertEqual(try machine(state: "{}").0.installStatus, .unreadable)
        let newer = InstallStateFixtures.v1().replacingOccurrences(of: "\"schema_version\":1", with: "\"schema_version\":9")
        XCTAssertEqual(try machine(state: newer).0.installStatus, .newer)
    }

    func testManualInstallingIsNotAFailureAndOffersFinish() throws {
        let (controller, _) = try machine(state: InstallStateFixtures.manual(phase: "installing"))
        XCTAssertEqual(controller.installStatus, .manualInstalling, "a manual installation survives a dead owner")
        XCTAssertEqual(controller.installMode, .manual)
        XCTAssertEqual(controller.installStatus?.text, text("install.status-manual"))
        XCTAssertTrue(controller.canFinishManualInstall)
        XCTAssertTrue(controller.canRetryInstall, "\"Начать заново\": the sheet says that the target is recreated empty (decision 6)")
        let unattended = try machine(state: InstallStateFixtures.v1(phase: "completed")).0
        XCTAssertFalse(unattended.canFinishManualInstall)
        XCTAssertEqual(try machine(state: InstallStateFixtures.manual()).0.installStatus, .prepared)
    }

    func testRetryIsOfferedAfterAFailureAndAPreparedStateOnly() throws {
        XCTAssertTrue(try machine(state: InstallStateFixtures.v1(phase: "failed")).0.canRetryInstall)
        XCTAssertTrue(try machine(state: InstallStateFixtures.v1(phase: "installing")).0.canRetryInstall, "a dead owner is a failure")
        XCTAssertTrue(try machine(state: InstallStateFixtures.v1()).0.canRetryInstall)
        XCTAssertFalse(try machine(state: InstallStateFixtures.v1(phase: "completed")).0.canRetryInstall)
        XCTAssertFalse(try machine(state: nil).0.canRetryInstall)
    }

    func testStatusTextsAndReasons() {
        XCTAssertEqual(InstallMachineStatus.installing(restarts: 2).text, AppLocalization.format("install.status-installing", defaultValue: "", arguments: [3]))
        XCTAssertEqual(InstallMachineStatus.prepared.text, text("install.status-prepared"))
        XCTAssertEqual(InstallMachineStatus.installed.text, text("install.status-installed"))
        for code in ["host_stop", "runner_exited", "stop_not_shutdown", "budget_exhausted", "reset_limit_exhausted", "marker_invalid"] {
            XCTAssertNotNil(InstallMachineStatus.reasonText(code: code), code)
            XCTAssertTrue(InstallMachineStatus.failed(code: code, message: nil).text.contains(InstallMachineStatus.reasonText(code: code) ?? "?"))
        }
        XCTAssertNil(InstallMachineStatus.reasonText(code: "something_else"))
    }

    func testWindowBadgeFollowsInstallPhase() {
        XCTAssertNil(InstallPresentation.bannerText(ControlV2InstallPhase(.absent)))
        let preparing = InstallPresentation.bannerText(ControlV2InstallPhase(.preparing, step: 2, attempt: 1))
        XCTAssertTrue(preparing?.contains(text("install.step-converting-media")) ?? false)
        XCTAssertEqual(InstallPresentation.bannerText(ControlV2InstallPhase(.installing, attempt: 1, restarts: 1)),
                       InstallMachineStatus.installing(restarts: 1).text)
        XCTAssertEqual(InstallPresentation.bannerText(ControlV2InstallPhase(.completed, attempt: 1)), text("install.banner-completed"))
        let failed = InstallPresentation.bannerText(ControlV2InstallPhase(.failed, attempt: 1, reason: .budgetExhausted))
        XCTAssertTrue(failed?.contains(InstallMachineStatus.reasonText(code: "budget_exhausted") ?? "?") ?? false)
        XCTAssertEqual(MachineWindowModel.subtitle(input: nil, profile: "P", install: "Установка"), "P · Установка")
        XCTAssertEqual(MachineWindowModel.subtitle(input: nil, profile: "P"), "P", "without a badge the subtitle is as before")
    }

    func testBootMediaGoesAfterCompletedAndOnlyWhenNoProcessHoldsTheMachine() throws {
        let (controller, bundle) = try machine(state: InstallStateFixtures.manual(phase: "completed", completion: "user"))
        XCTAssertNotNil(controller.config?.bootMedia)
        XCTAssertTrue(controller.reconcileCompletedInstall())
        XCTAssertNil(controller.config?.bootMedia)
        guard case .valid(let onDisk) = BundleConfigCodec.read(bundle: bundle) else { return XCTFail("config.plist") }
        XCTAssertNil(onDisk.bootMedia)
        XCTAssertFalse(controller.reconcileCompletedInstall(), "nothing to do the second time")
        let (installing, _) = try machine(state: InstallStateFixtures.manual(phase: "installing"))
        XCTAssertFalse(installing.reconcileCompletedInstall())
        XCTAssertNotNil(installing.config?.bootMedia)
    }

    func testCtrlAltDeleteAndClickCaptureBelongToProfile128() {
        XCTAssertEqual(CtrlAltDelete.usages, [0xE0, 0xE2, 0x4C])
        let ready = InputPhase.ready(guestDelivery: true)
        XCTAssertTrue(MachineWindowModel.canSendCtrlAltDelete(profile: .windowsX64, captured: true, run: .running, input: ready))
        XCTAssertFalse(MachineWindowModel.canSendCtrlAltDelete(profile: .windowsX64, captured: false, run: .running, input: ready), "not captured")
        XCTAssertFalse(MachineWindowModel.canSendCtrlAltDelete(profile: .windowsX64, captured: true, run: .paused, input: ready))
        XCTAssertFalse(MachineWindowModel.canSendCtrlAltDelete(profile: .windowsX64, captured: true, run: .running, input: .ready(guestDelivery: false)),
                       "an unattended installation has no input channel")
        XCTAssertFalse(MachineWindowModel.canSendCtrlAltDelete(profile: .displayTestPattern, captured: true, run: .running, input: ready))
        XCTAssertTrue(MachineWindowModel.capturesByClick(profile: .windowsX64))
        XCTAssertFalse(MachineWindowModel.capturesByClick(profile: .displayTestPattern))
        XCTAssertFalse(MachineWindowModel.capturesByClick(profile: nil))
    }

    func testDeletingFilesIsAllowedForTheWindowsProfile() throws {
        XCTAssertTrue(LibraryModel.canDeleteFiles(of: try machine(state: nil).0), "a Windows machine with a disk")
        let test = try machine(state: nil, profile: .displayTestPattern).0
        XCTAssertTrue(LibraryModel.canDeleteFiles(of: test), "a test machine without a disk")
    }
}
