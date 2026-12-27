import Darwin
import Foundation
import ODLocalization
@testable import ODShared
import XCTest
@testable import OpenDesktop

// Tests of the model of the "Create machine" wizard (S11-08a, Sources/App/CreateMachineModel.swift): validation of every step, the limits,
// the confirmation and the cancellation. No window, no VMHost, no process. The default directory is a temporary one; the tests check that
// nothing is created in it by the model. Run: `swift test --filter CreateMachineModel` from apps/.

final class CreateMachineModelTests: XCTestCase {
    private let gib: UInt64 = 1 << 30
    private var root: URL!
    /// `availableSpace` answers this value (nil: unknown).
    private var free: UInt64? = 1 << 40

    override func setUpWithError() throws {
        root = URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("create-machine-\(getpid())-\(UUID().uuidString)", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        free = 1 << 40
    }

    override func tearDownWithError() throws {
        try? FileManager.default.removeItem(at: root)
    }

    private var library: URL { root.appendingPathComponent("Open Desktop", isDirectory: true) }

    private func makeModel(hostMemory: UInt64 = 64 << 30, name: String = "") -> CreateMachineModel {
        let environment = CreateMachineEnvironment(hostMemoryBytes: hostMemory, defaultDirectory: library, availableSpace: { [unowned self] _ in self.free })
        return CreateMachineModel(environment: environment, name: name)
    }

    private func makeLibraryDirectory() throws {
        try FileManager.default.createDirectory(at: library, withIntermediateDirectories: true)
    }

    private func messages(_ model: CreateMachineModel, _ step: CreateMachineStep) -> [String] { model.errors(for: step).map(\.message) }

    /// A model that stands on the summary with valid values.
    private func modelOnSummary(disk: Bool) throws -> CreateMachineModel {
        let model = makeModel(name: "Test")
        model.diskEnabled = disk
        for _ in 0..<4 { XCTAssertTrue(model.advance()) }
        XCTAssertEqual(model.currentStep, .summary)
        return model
    }

    private func entries(of directory: URL) -> [String]? {
        try? FileManager.default.contentsOfDirectory(atPath: directory.path).sorted()
    }

    // MARK: step 1, name

    func testNameRules() throws {
        let model = makeModel()
        XCTAssertEqual(model.errors(for: .name).count, 1, "empty")
        XCTAssertFalse(model.canAdvance)
        model.name = "   "
        XCTAssertEqual(model.errors(for: .name).count, 1, "spaces only")
        model.name = "a\tb"
        XCTAssertEqual(model.errors(for: .name).count, 1, "control character")
        model.name = "a\u{7F}b"
        XCTAssertEqual(model.errors(for: .name).count, 1, "DEL")
        model.name = String(repeating: "a", count: 129)
        XCTAssertEqual(model.errors(for: .name).count, 1, "129 bytes")
        model.name = String(repeating: "я", count: 65)  // 130 bytes: the limit counts bytes of UTF-8, not characters
        XCTAssertEqual(model.errors(for: .name).count, 1, "130 bytes in 65 characters")
        model.name = String(repeating: "a", count: 128)
        XCTAssertTrue(model.errors(for: .name).isEmpty, "128 bytes")
        model.name = String(repeating: "я", count: 64)
        XCTAssertTrue(model.errors(for: .name).isEmpty, "128 bytes in 64 characters")
        model.name = "Рабочая машина 1"
        XCTAssertTrue(model.errors(for: .name).isEmpty)
        XCTAssertTrue(model.canAdvance)
        // The name is never edited by the model.
        model.name = " a "
        XCTAssertEqual(model.name, " a ")
        XCTAssertTrue(model.errors(for: .name).isEmpty)
    }

    func testBundleDirectoryNameFollowsVMBundleRules() {
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: "Мой Windows"), "Мой Windows.odvm")
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: "a/b:c"), "a_b_c.odvm")
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: ".hidden"), "_hidden.odvm")
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: ".."), "_..odvm")
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: "///"), "Machine.odvm")
        XCTAssertEqual(CreateMachineModel.bundleDirectoryName(for: ". ."), "_ ..odvm")
        // `/` and `:` are legal in the name (the directory name replaces them), the control characters are not (they are an error).
        let model = makeModel(name: "a/b:c")
        XCTAssertTrue(model.errors(for: .name).isEmpty)
        XCTAssertEqual(model.bundleURL.lastPathComponent, "a_b_c.odvm")
        XCTAssertEqual(model.bundleURL.deletingLastPathComponent().path, library.path)
    }

    func testDuplicateBundleIsAnErrorOfTheStep() throws {
        try makeLibraryDirectory()
        let model = makeModel(name: "Test")
        XCTAssertTrue(model.errors(for: .name).isEmpty, "no such directory yet")
        try FileManager.default.createDirectory(at: library.appendingPathComponent("Test.odvm"), withIntermediateDirectories: true)
        XCTAssertEqual(model.errors(for: .name).count, 1)
        XCTAssertTrue(messages(model, .name)[0].contains("Test.odvm"))
        XCTAssertFalse(model.advance())
        XCTAssertEqual(model.currentStep, .name)
        // A different name that gives the same directory name is a duplicate as well (the check is on the directory name).
        model.name = "Test"
        let other = makeModel(name: "Te/st")
        XCTAssertTrue(other.errors(for: .name).isEmpty)
        try FileManager.default.createDirectory(at: library.appendingPathComponent("Te_st.odvm"), withIntermediateDirectories: true)
        XCTAssertEqual(other.errors(for: .name).count, 1)
        // A dangling symlink with that name also counts as taken (lstat, nothing is followed).
        let linked = makeModel(name: "Link")
        try FileManager.default.createSymbolicLink(at: library.appendingPathComponent("Link.odvm"), withDestinationURL: root.appendingPathComponent("nowhere"))
        XCTAssertEqual(linked.errors(for: .name).count, 1)
        // Another name is free.
        model.name = "Test 2"
        XCTAssertTrue(model.errors(for: .name).isEmpty)
        XCTAssertTrue(model.advance())
    }

    // MARK: step 2, profile

    func testProfilesAreTheClosedListAndLabeledTestOnly() {
        let model = makeModel(name: "x")
        XCTAssertEqual(model.profileChoices.map(\.profile.rawValue), ["display-test-pattern", "display-two-screens-test", "windows-x64"])
        XCTAssertEqual(model.profileChoices.map(\.profile), MachineProfile.allCases)
        let testProfileDetail = AppLocalization.string("create.profile-test-detail", defaultValue: "Test only, no guest")
        for choice in model.profileChoices where !choice.profile.hasGuest { XCTAssertEqual(choice.detail, testProfileDetail, choice.title) }
        XCTAssertNotEqual(model.profileChoices.last?.detail, testProfileDetail, "Windows is not a test profile")
        XCTAssertEqual(model.profile, .displayTestPattern)
        XCTAssertTrue(model.advance())
        XCTAssertEqual(model.currentStep, .profile)
        XCTAssertTrue(model.errors(for: .profile).isEmpty)
        model.profile = .displayTwoScreensTest
        XCTAssertTrue(model.advance())
        XCTAssertEqual(model.currentStep, .memory)
    }

    func testDuplicatePrefillKeepsProfileAndMemoryButCreatesFreshIdentity() throws {
        let sourceIdentity = "11111111-2222-4333-8444-555555555555"
        let model = CreateMachineModel(
            environment: CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { _ in 1 << 40 }),
            name: "Copy of Source", profile: .displayTwoScreensTest, memoryMiB: 8192)
        XCTAssertEqual(model.name, "Copy of Source")
        XCTAssertEqual(model.profile, .displayTwoScreensTest)
        XCTAssertEqual(model.memoryMiB, 8192)
        XCTAssertFalse(model.diskEnabled)
        for _ in 0..<4 { XCTAssertTrue(model.advance()) }
        let plan = try XCTUnwrap(model.confirm())
        XCTAssertEqual(plan.config.machineProfile, .displayTwoScreensTest)
        XCTAssertEqual(plan.config.memoryMiB, 8192)
        XCTAssertTrue(plan.config.disks.isEmpty)
        XCTAssertNotEqual(plan.config.identity, sourceIdentity)
        XCTAssertEqual(BundleText.isCanonicalUUID(plan.config.identity), true)
    }

    // MARK: step 3, memory

    func testMemoryDefaultAndRange() {
        let model = makeModel(hostMemory: 256 * gib, name: "x")  // the half-of-host rule does not interfere with the fixed range
        XCTAssertEqual(model.memoryMiB, 4096)
        XCTAssertTrue(model.errors(for: .memory).isEmpty)
        for value in [255, 0, -1, 65_537, 1_000_000] {
            model.memoryMiB = value
            XCTAssertEqual(model.errors(for: .memory).count, 1, "\(value)")
            let expected = AppLocalization.format(
                "create.memory-range",
                defaultValue: "Memory %ld MiB is outside the allowed range of %ld to %ld MiB.",
                arguments: [value, BundleConfigLimits.minMemoryMiB, BundleConfigLimits.maxMemoryMiB])
            XCTAssertEqual(messages(model, .memory)[0], expected, "the message names the value and limits")
        }
        for value in [256, 257, 65_535, 65_536] {
            model.memoryMiB = value
            XCTAssertTrue(model.errors(for: .memory).isEmpty, "\(value)")
        }
    }

    func testMemoryAboveHalfOfHostMemoryAndNoSilentCorrection() {
        let model = makeModel(hostMemory: 8 * gib, name: "x")  // limit 4096 MiB
        XCTAssertEqual(model.hostMemoryLimitMiB, 4096)
        XCTAssertTrue(model.errors(for: .memory).isEmpty, "the default fits a host with 8 GiB")
        model.memoryMiB = 4097
        XCTAssertEqual(model.errors(for: .memory).count, 1)
        let expectedLimit = AppLocalization.format(
            "create.memory-host-limit",
            defaultValue: "Memory %ld MiB exceeds half of this computer’s memory; the maximum is %ld MiB.",
            arguments: [4097, 4096])
        XCTAssertEqual(messages(model, .memory)[0], expectedLimit)
        // Odd host memory: the limit is rounded down like `BundleConfig.launchRefusal`.
        XCTAssertEqual(makeModel(hostMemory: 8 * gib + (1 << 20) - 1).hostMemoryLimitMiB, 4096)
        XCTAssertEqual(makeModel(hostMemory: 8 * gib + (2 << 20)).hostMemoryLimitMiB, 4097)
        // The default of 4096 MiB does not fit a host with 4 GiB: an error of the step, the value is kept as it is.
        let small = makeModel(hostMemory: 4 * gib, name: "x")
        XCTAssertEqual(small.errors(for: .memory).count, 1)
        XCTAssertEqual(small.memoryMiB, 4096)
        XCTAssertTrue(small.advance() && small.advance())
        XCTAssertEqual(small.currentStep, .memory)
        XCTAssertFalse(small.advance(), "the error blocks the step")
        XCTAssertEqual(small.currentStep, .memory)
        XCTAssertEqual(small.memoryMiB, 4096, "no silent correction")
        small.memoryMiB = 2048
        XCTAssertTrue(small.advance())
        XCTAssertEqual(small.currentStep, .disk)
    }

    func testMemoryRuleAgreesWithLaunchRefusal() {
        for (host, memory) in [(8 * gib, 4096), (8 * gib, 4097), (64 * gib, 32_768), (64 * gib, 32_769), (4 * gib, 4096)] {
            let model = makeModel(hostMemory: host, name: "x")
            model.memoryMiB = memory
            var config = BundleConfig(name: "x")
            config.memoryMiB = memory
            let refused: Bool
            if case .hostMemoryExceeded? = config.launchRefusal(hostMemoryBytes: host) { refused = true } else { refused = false }
            XCTAssertEqual(!model.errors(for: .memory).isEmpty, refused, "host \(host / gib) GiB, \(memory) MiB")
        }
    }

    // MARK: step 4, disk

    func testDiskStepIsSkippedWithoutDisk() {
        let model = makeModel(name: "x")
        XCTAssertFalse(model.diskEnabled)
        model.diskCapacityBytes = 7  // not looked at while the disk is off
        XCTAssertTrue(model.issues(for: .disk).isEmpty)
    }

    func testDiskCapacityRules() {
        let model = makeModel(name: "x")
        model.diskEnabled = true
        XCTAssertEqual(model.diskCapacityBytes, 32 * gib)
        XCTAssertTrue(model.errors(for: .disk).isEmpty)
        for value: UInt64 in [0, 1, 511, 513, 1000, (1 << 20) + 1] {
            model.diskCapacityBytes = value
            XCTAssertEqual(model.errors(for: .disk).count, 1, "\(value)")
        }
        for value: UInt64 in [512, 1024, 1 << 20, 64 * gib] {
            model.diskCapacityBytes = value
            XCTAssertTrue(model.errors(for: .disk).isEmpty, "\(value)")
        }
        // Above Int64.max (a multiple of 512, so only the upper limit refuses it).
        model.diskCapacityBytes = UInt64(Int64.max) + 1
        XCTAssertEqual(model.errors(for: .disk).count, 1)
        model.diskCapacityBytes = UInt64.max - 511
        XCTAssertEqual(model.errors(for: .disk).count, 1)
        model.diskCapacityBytes = UInt64(Int64.max) - 511  // the largest multiple of 512 not above Int64.max
        free = nil
        XCTAssertTrue(model.errors(for: .disk).isEmpty)
    }

    func testDiskLargerThanFreeSpaceIsAWarningNotAnError() throws {
        free = 10 * gib
        let model = makeModel(name: "x")
        model.diskEnabled = true
        model.diskCapacityBytes = 10 * gib  // equal: no warning
        XCTAssertTrue(model.issues(for: .disk).isEmpty)
        model.diskCapacityBytes = 10 * gib + 512
        XCTAssertTrue(model.errors(for: .disk).isEmpty)
        let warnings = model.warnings(for: .disk)
        XCTAssertEqual(warnings.count, 1)
        let expectedWarning = AppLocalization.format(
            "create.disk-exceeds-free-space",
            defaultValue: "Disk capacity (%@) exceeds free space on the volume (%@). The image is sparse and may not reserve disk space (this is an unverified assumption), but the machine process will refuse creation if free space is below the requested capacity.",
            arguments: [CreateMachineModel.format(10 * gib + 512), CreateMachineModel.format(10 * gib)]
        )
        XCTAssertEqual(warnings[0].message, expectedWarning, "the warning explains the sparse-file hypothesis and VMHost refusal")
        XCTAssertEqual(model.availableSpaceBytes, 10 * gib)
        XCTAssertTrue(model.advance() && model.advance() && model.advance())
        XCTAssertTrue(model.advance(), "a warning does not block the step")
        XCTAssertEqual(model.currentStep, .summary)
        // Unknown free space: no warning.
        free = nil
        XCTAssertTrue(model.issues(for: .disk).isEmpty)
        XCTAssertNil(model.availableSpaceBytes)
    }

    func testVolumeAvailableBytesOfExistingAndMissingDirectory() throws {
        let existing = CreateMachineModel.volumeAvailableBytes(at: root)
        XCTAssertNotNil(existing)
        // A directory that does not exist yet is measured at its nearest existing ancestor and is not created.
        let missing = root.appendingPathComponent("a/b/c", isDirectory: true)
        XCTAssertNotNil(CreateMachineModel.volumeAvailableBytes(at: missing))
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent("a").path))
    }

    // MARK: step 5, summary and confirmation

    func testSummaryWarnsAboutDurabilityOnlyForAMachineWithADisk() throws {
        let withoutDisk = try modelOnSummary(disk: false)
        XCTAssertTrue(withoutDisk.issues(for: .summary).isEmpty)
        let withDisk = try modelOnSummary(disk: true)
        let warnings = withDisk.warnings(for: .summary).map(\.message)
        XCTAssertEqual(warnings.count, 1)
        XCTAssertEqual(
            warnings[0],
            AppLocalization.string(
                "create.disk-not-runnable-warning",
                defaultValue: "Machines with a disk cannot run in this version until the storage reliability work (stage 9) is complete: launch will be refused with “unsupported_durability”. The disk will be created, but the machine cannot be used yet."
            )
        )
        XCTAssertTrue(withDisk.errors(for: .summary).isEmpty)
        let diskFileLabel = AppLocalization.string("create.summary-disk-file", defaultValue: "Disk file")
        XCTAssertTrue(withDisk.summaryLines().contains { $0.label == diskFileLabel && $0.value == "disks/disk0.img" })
        XCTAssertFalse(withoutDisk.summaryLines().contains { $0.label == diskFileLabel })
        let memoryLabel = AppLocalization.string("create.summary-memory", defaultValue: "Memory")
        let memoryValue = AppLocalization.format("create.summary-memory-value", defaultValue: "%ld MiB", arguments: [4096])
        XCTAssertTrue(withDisk.summaryLines().contains { $0.label == memoryLabel && $0.value == memoryValue })
    }

    func testConfirmReturnsThePlanWithoutCreatingAnything() throws {
        let model = try modelOnSummary(disk: true)
        model.diskCapacityBytes = 1 << 20
        let plan = try XCTUnwrap(model.confirm())
        XCTAssertEqual(model.phase, .confirmed)
        XCTAssertEqual(plan.bundleURL.lastPathComponent, "Test.odvm")
        XCTAssertEqual(plan.config.name, "Test")
        XCTAssertEqual(plan.config.machineProfile, .displayTestPattern)
        XCTAssertEqual(plan.config.memoryMiB, 4096)
        XCTAssertEqual(plan.config.disks, [BundleDisk(location: .inBundle(name: "disk0.img"))])
        XCTAssertEqual(plan.disk, CreateMachineDiskPlan(name: "disk0.img", capacityBytes: 1 << 20))
        // The session of the creation configures a machine WITHOUT disks (VM_BUNDLE 5.1 step 3); the final file has the disk.
        XCTAssertTrue(plan.creationConfigure.disks.isEmpty)
        XCTAssertNil(plan.creationConfigure.validate())
        XCTAssertEqual(plan.config.controlConfigure().disks.count, 1)
        // The final config is something the reader accepts as valid (the encoder re-reads what it writes).
        XCTAssertNoThrow(try BundleConfigCodec.encode(plan.config))
        // Nothing was created: not the bundle, not even the default directory.
        XCTAssertFalse(FileManager.default.fileExists(atPath: library.path))
        XCTAssertEqual(entries(of: root), [])
        // A second confirmation is refused.
        XCTAssertNil(model.confirm())
    }

    func testPlanWithoutDiskAndTwoScreens() throws {
        let model = makeModel(name: "Две/панели")
        model.profile = .displayTwoScreensTest
        model.memoryMiB = 1024
        for _ in 0..<4 { XCTAssertTrue(model.advance()) }
        let plan = try XCTUnwrap(model.confirm())
        XCTAssertNil(plan.disk)
        XCTAssertTrue(plan.config.disks.isEmpty)
        XCTAssertEqual(plan.config.displayScreens, 2)
        XCTAssertEqual(plan.creationConfigure.machineProfile, 4)
        XCTAssertEqual(plan.creationConfigure.memoryMiB, 1024)
        XCTAssertEqual(plan.bundleURL.lastPathComponent, "Две_панели.odvm")
        XCTAssertEqual(plan.config.name, "Две/панели", "the name in config.plist is not changed by the directory name rule")
        XCTAssertNoThrow(try BundleConfigCodec.encode(plan.config))
    }

    func testConfirmChecksEverythingAgainAtTheEnd() throws {
        let model = try modelOnSummary(disk: false)
        XCTAssertTrue(model.canConfirm)
        // The directory appears while the wizard stands on the summary: no plan, an error on the name step and on the summary.
        try makeLibraryDirectory()
        try FileManager.default.createDirectory(at: library.appendingPathComponent("Test.odvm"), withIntermediateDirectories: true)
        XCTAssertFalse(model.canConfirm)
        XCTAssertNil(model.confirm())
        XCTAssertEqual(model.errors(for: .summary).count, 1)
        XCTAssertEqual(model.phase, .editing)
        // Values changed behind a step are caught too: back to the name, a new name, forward again.
        model.back(); model.back(); model.back(); model.back()
        XCTAssertEqual(model.currentStep, .name)
        model.name = "Test 2"
        for _ in 0..<4 { XCTAssertTrue(model.advance()) }
        XCTAssertNotNil(model.confirm())
    }

    func testConfirmOnlyOnTheSummary() {
        let model = makeModel(name: "x")
        XCTAssertNil(model.confirm())
        XCTAssertTrue(model.advance())
        XCTAssertNil(model.confirm())
    }

    // MARK: navigation

    func testStepsGoInOrderAndBackKeepsTheValues() {
        let model = makeModel(name: "x")
        XCTAssertEqual(model.activeSteps, [.name, .profile, .memory, .disk, .summary], "a test profile has no ISO and no account")
        XCTAssertEqual(model.currentStep, .name)
        model.back()
        XCTAssertEqual(model.currentStep, .name)
        model.profile = .displayTwoScreensTest
        model.memoryMiB = 512
        model.diskEnabled = true
        model.diskCapacityBytes = 4096
        var seen: [CreateMachineStep] = [model.currentStep]
        while model.advance() { seen.append(model.currentStep) }
        XCTAssertEqual(seen, model.activeSteps)
        XCTAssertFalse(model.advance(), "no step after the summary")
        for _ in 0..<4 { model.back() }
        XCTAssertEqual(model.currentStep, .name)
        XCTAssertEqual(model.name, "x")
        XCTAssertEqual(model.profile, .displayTwoScreensTest)
        XCTAssertEqual(model.memoryMiB, 512)
        XCTAssertTrue(model.diskEnabled)
        XCTAssertEqual(model.diskCapacityBytes, 4096)
    }

    func testAdvanceIsRefusedWhileTheStepHasAnError() {
        let model = makeModel()
        XCTAssertFalse(model.advance())
        XCTAssertEqual(model.currentStep, .name)
        XCTAssertFalse(model.errors(for: .name).isEmpty)
        model.name = "ok"
        XCTAssertTrue(model.advance())
        model.memoryMiB = 100
        XCTAssertTrue(model.advance(), "an error of a later step does not block the earlier one")
        XCTAssertEqual(model.currentStep, .memory)
        XCTAssertFalse(model.advance())
        XCTAssertEqual(model.currentStep, .memory)
        model.diskEnabled = true
        model.diskCapacityBytes = 5
        model.memoryMiB = 256
        XCTAssertTrue(model.advance())
        XCTAssertEqual(model.currentStep, .disk)
        XCTAssertFalse(model.advance())
        XCTAssertEqual(model.currentStep, .disk)
    }

    // MARK: cancellation

    func testCancelAtAnyStepCreatesNothing() throws {
        for stopAt in makeModel().activeSteps {
            let model = makeModel(name: "Cancel \(stopAt.rawValue)")
            model.diskEnabled = true
            model.diskCapacityBytes = 1 << 20
            while model.currentStep != stopAt { XCTAssertTrue(model.advance()) }
            let before = entries(of: root)
            XCTAssertEqual(before, [])
            model.cancel()
            XCTAssertEqual(model.phase, .cancelled, "\(stopAt)")
            // The library directory was not created and nothing is in the temporary root.
            XCTAssertFalse(FileManager.default.fileExists(atPath: library.path), "\(stopAt)")
            XCTAssertEqual(entries(of: root), before, "\(stopAt)")
            // A cancelled wizard goes nowhere and confirms nothing.
            XCTAssertFalse(model.advance())
            XCTAssertNil(model.confirm())
            XCTAssertFalse(model.canAdvance)
            XCTAssertFalse(model.canConfirm)
            model.back()
            XCTAssertEqual(model.currentStep, stopAt)
            model.cancel()
            XCTAssertEqual(model.phase, .cancelled)
        }
    }

    func testCancelAfterAllStepsLeavesAnExistingLibraryUntouched() throws {
        try makeLibraryDirectory()
        let keep = library.appendingPathComponent("Other.odvm", isDirectory: true)
        try FileManager.default.createDirectory(at: keep, withIntermediateDirectories: true)
        try Data("x".utf8).write(to: keep.appendingPathComponent("config.plist"))
        let model = try modelOnSummary(disk: true)
        model.cancel()
        XCTAssertEqual(entries(of: library), ["Other.odvm"])
        XCTAssertEqual(entries(of: keep), ["config.plist"])
        XCTAssertEqual(try Data(contentsOf: keep.appendingPathComponent("config.plist")), Data("x".utf8))
        XCTAssertNil(model.confirm())
    }

    func testConfirmedWizardCannotBeCancelled() throws {
        let model = try modelOnSummary(disk: false)
        XCTAssertNotNil(model.confirm())
        model.cancel()
        XCTAssertEqual(model.phase, .confirmed)
    }

    // MARK: profile windows-x64 (slice 7a)

    private func makeISO(bytes: Int = 2048) throws -> URL {
        try makeLibraryDirectory()
        let url = root.appendingPathComponent("install-\(UUID().uuidString).iso")
        try Data(repeating: 1, count: bytes).write(to: url)
        return url
    }

    /// A model for the profile whose picker answers `picked` (no panel is ever shown) and whose bookmark is plain.
    private func makeWindowsModel(mode: InstallMode, account: ManualAccount = .default, picked: URL? = nil) -> CreateMachineModel {
        var environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { [unowned self] _ in self.free })
        environment.pickISO = { picked }
        environment.makeBookmark = { try $0.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil) }
        let model = CreateMachineModel(environment: environment, name: "Win")
        model.profile = .windowsX64
        model.installMode = mode
        model.manualAccount = account
        return model
    }

    func testStepsDependOnTheProfileAndTheMode() {
        XCTAssertEqual(makeModel(name: "x").activeSteps, [.name, .profile, .memory, .disk, .summary])
        XCTAssertEqual(InstallMode.default, .manual)
        XCTAssertEqual(ManualAccount.default, .local, "the default of the manual account is ONE constant")
        XCTAssertEqual(makeWindowsModel(mode: .manual, account: .local).activeSteps, [.name, .profile, .iso, .account, .memory, .disk, .summary])
        XCTAssertEqual(makeWindowsModel(mode: .manual, account: .none).activeSteps, [.name, .profile, .iso, .memory, .disk, .summary])
        XCTAssertEqual(makeWindowsModel(mode: .unattended, account: .none).activeSteps, [.name, .profile, .iso, .account, .memory, .disk, .summary])
        let model = makeWindowsModel(mode: .manual, account: .none)
        XCTAssertEqual(model.stepCount, 6)
    }

    func testWindowsProfileDefaultsAndLimits() {
        let model = makeWindowsModel(mode: .manual, account: .none)
        XCTAssertEqual(model.memoryMiB, 4096)
        XCTAssertTrue(model.diskEnabled, "the disk is not optional for Windows")
        XCTAssertEqual(model.diskCapacityBytes, 64 * gib)
        model.memoryMiB = 4095
        XCTAssertEqual(messages(model, .memory).count, 1)
        model.memoryMiB = 4096
        XCTAssertTrue(model.errors(for: .memory).isEmpty)
        model.diskCapacityBytes = 63 * gib
        XCTAssertEqual(model.errors(for: .disk).count, 1)
        model.diskCapacityBytes = 1024 * gib
        XCTAssertEqual(model.errors(for: .disk).count, 1)
        model.diskCapacityBytes = 1023 * gib
        XCTAssertTrue(model.errors(for: .disk).isEmpty)
        // Back to a test profile: the disk is optional again.
        model.profile = .displayTestPattern
        XCTAssertFalse(model.diskEnabled)
    }

    func testTheIsoStepIsMandatoryAndTheFilePickerIsInjected() throws {
        // A cancelled picker leaves the step with an error: the wizard cannot go on without an ISO.
        let cancelled = makeWindowsModel(mode: .manual, account: .none, picked: nil)
        XCTAssertTrue(cancelled.advance()); XCTAssertTrue(cancelled.advance())
        XCTAssertEqual(cancelled.currentStep, .iso)
        XCTAssertFalse(cancelled.canAdvance)
        XCTAssertFalse(cancelled.advance())
        cancelled.chooseISO()
        XCTAssertNil(cancelled.isoURL)
        XCTAssertFalse(cancelled.canAdvance)
        // A missing file, an empty file and a directory are errors of the step.
        let missing = makeWindowsModel(mode: .manual, account: .none, picked: root.appendingPathComponent("nope.iso"))
        _ = missing.advance(); _ = missing.advance()
        missing.chooseISO()
        XCTAssertFalse(missing.canAdvance, "no bookmark can be made of a missing file")
        let empty = try makeISO(bytes: 0)
        let emptyModel = makeWindowsModel(mode: .manual, account: .none, picked: empty)
        _ = emptyModel.advance(); _ = emptyModel.advance()
        emptyModel.chooseISO()
        XCTAssertFalse(emptyModel.canAdvance)
        // A real file passes, and the bookmark is kept (a bookmark, never a path).
        let iso = try makeISO()
        let ok = makeWindowsModel(mode: .manual, account: .none, picked: iso)
        _ = ok.advance(); _ = ok.advance()
        ok.chooseISO()
        XCTAssertEqual(ok.isoURL, iso)
        XCTAssertNotNil(ok.isoBookmark)
        XCTAssertTrue(ok.canAdvance)
        // The file vanishes after it was chosen: the summary cannot be confirmed.
        _ = ok.advance(); _ = ok.advance(); _ = ok.advance()
        XCTAssertEqual(ok.currentStep, .summary)
        XCTAssertTrue(ok.canConfirm)
        try FileManager.default.removeItem(at: iso)
        XCTAssertFalse(ok.canConfirm)
        XCTAssertNil(ok.confirm())
        // A failing bookmark is a problem of the step, not a silent path.
        var environment = CreateMachineEnvironment(hostMemoryBytes: 64 << 30, defaultDirectory: library, availableSpace: { _ in 1 << 40 })
        let other = try makeISO()
        environment.pickISO = { other }
        environment.makeBookmark = { _ in throw NSError(domain: "test", code: 1) }
        let failing = CreateMachineModel(environment: environment, name: "Win")
        failing.profile = .windowsX64
        _ = failing.advance(); _ = failing.advance()
        failing.chooseISO()
        XCTAssertNil(failing.isoURL)
        XCTAssertFalse(failing.canAdvance)
    }

    func testAccountStepValidatesTheNameAndThePassword() throws {
        let model = makeWindowsModel(mode: .unattended, picked: try makeISO())
        _ = model.advance(); _ = model.advance(); model.chooseISO(); _ = model.advance()
        XCTAssertEqual(model.currentStep, .account)
        func problems(_ user: String, _ password: String, _ confirmation: String? = nil) -> Int {
            model.userName = user; model.password = password; model.passwordConfirmation = confirmation ?? password
            return model.errors(for: .account).count
        }
        XCTAssertEqual(problems("", "x"), 1, "empty name")
        XCTAssertEqual(problems("od8", ""), 1, "empty password")
        XCTAssertEqual(problems("имя", "x"), 1, "not ASCII")
        XCTAssertEqual(problems(String(repeating: "a", count: 21), "x"), 1, "longer than 20")
        XCTAssertEqual(problems("Administrator", "x"), 1, "built-in name, without case")
        XCTAssertEqual(problems("guest", "x"), 1)
        XCTAssertEqual(problems("od8", "line\nbreak"), 1, "no LF")
        XCTAssertEqual(problems("od8", "cr\rhere"), 1, "no CR")
        XCTAssertEqual(problems("od8", String(repeating: "p", count: 128)), 1, "longer than 127")
        XCTAssertEqual(problems("od8", "secret", "other"), 1, "confirmation differs")
        XCTAssertEqual(problems("", "", "x"), 3)
        XCTAssertEqual(problems("od8-test_1", String(repeating: "p", count: 127)), 0)
        XCTAssertTrue(model.canAdvance)
    }

    func testSummaryWarnsAboutWhatTheAdrNames() throws {
        func warnings(_ model: CreateMachineModel) -> Set<String> { Set(model.warnings(for: .summary).map(\.message)) }
        func text(_ key: String) -> String { AppLocalization.string(key, defaultValue: "") }
        let iso = try makeISO()
        let unattended = makeWindowsModel(mode: .unattended, picked: iso)
        _ = unattended.advance(); _ = unattended.advance(); unattended.chooseISO(); _ = unattended.advance()
        unattended.userName = "od8"; unattended.password = "pw"; unattended.passwordConfirmation = "pw"
        for _ in 0..<4 { _ = unattended.advance() }
        XCTAssertEqual(unattended.currentStep, .summary)
        let shown = warnings(unattended)
        for key in ["create.warn-autologon", "create.warn-edition", "create.warn-no-input", "create.warn-durability", "create.warn-space", "create.warn-duration"] {
            XCTAssertTrue(shown.contains(text(key)), key)
        }
        let manual = makeWindowsModel(mode: .manual, account: .none, picked: iso)
        _ = manual.advance(); _ = manual.advance(); manual.chooseISO(); _ = manual.advance(); _ = manual.advance(); _ = manual.advance()
        XCTAssertEqual(manual.currentStep, .summary)
        let manualShown = warnings(manual)
        for key in ["create.warn-manual", "create.warn-manual-stop", "create.warn-manual-latency", "create.warn-durability", "create.warn-space", "create.warn-duration"] {
            XCTAssertTrue(manualShown.contains(text(key)), key)
        }
        XCTAssertFalse(manualShown.contains(text("create.warn-autologon")))
        // The summary never shows the password, not even its length.
        let lines = unattended.summaryLines().flatMap { [$0.label, $0.value] }
        XCTAssertFalse(lines.contains("pw"))
        XCTAssertTrue(unattended.summaryLines().contains { $0.value == "od8" })
    }

    func testConfirmOfAWindowsMachineBuildsTheFinalConfigAndDropsThePassword() throws {
        let iso = try makeISO()
        let model = makeWindowsModel(mode: .unattended, picked: iso)
        _ = model.advance(); _ = model.advance(); model.chooseISO(); _ = model.advance()
        model.userName = "od8"; model.password = "pw-secret"; model.passwordConfirmation = "pw-secret"
        for _ in 0..<4 { _ = model.advance() }
        let plan = try XCTUnwrap(model.confirm())
        XCTAssertEqual(plan.config.machineProfile, .windowsX64)
        XCTAssertEqual(plan.config.disks, [BundleDisk(location: .inBundle(name: "system.raw"))])
        XCTAssertNotNil(plan.config.bootMedia)
        XCTAssertEqual(plan.disk?.name, "system.raw")
        XCTAssertEqual(plan.install?.mode, .unattended)
        XCTAssertEqual(plan.install?.user, "od8")
        XCTAssertEqual(model.password, ""); XCTAssertEqual(model.passwordConfirmation, "")
        XCTAssertEqual(plan.creationConfigure.machineProfile, 128)
        // The request is built in the ONE place; the manual mode without an account has no name and no password.
        let request = try XCTUnwrap(plan.install?.prepareRequest())
        XCTAssertEqual(request.mode, .unattended)
        let manualPlan = CreateMachineInstallPlan(mode: .manual, manualAccount: .none, isoURL: iso, user: "", password: nil)
        XCTAssertEqual(manualPlan.prepareRequest().flags, ControlV2PrepareInstall.flagManual)
        XCTAssertFalse(manualPlan.sendsAccount)
        XCTAssertTrue(CreateMachineInstallPlan(mode: .manual, manualAccount: .local, isoURL: iso, user: "a", password: nil).sendsAccount)
        // Nothing was created by the model.
        XCTAssertNil(entries(of: library)?.first { $0.hasSuffix(".odvm") })
    }
}
