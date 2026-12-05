import AppKit
import Foundation
import ODLocalization
import ODShared
import SwiftUI
import UniformTypeIdentifiers

// "Повторить установку" (ADR-0034, INSTALL_MESSAGES.md 2): a new `PREPARE_INSTALL` for a machine whose installation failed or was prepared and
// never started. The bundle, `config.plist` and the disk exist; the ISO comes from the bookmark `boot_media` of the configuration (or the user
// chooses it again when the file is gone). The unattended mode asks for the password again: the application never keeps it (D3). The
// manual mode asks the account only when `ManualAccount.default` is `local`. The run is `CreateMachineExecutor` with `plan.reprepare`.
// "Завершить установку" (manual mode) is the same executor with `plan.finishInstall` (`FINISH_INSTALL`).

final class InstallRetryModel: ObservableObject {
    let bundleURL: URL
    let config: BundleConfig
    let mode: InstallMode
    let manualAccount = ManualAccount.default
    /// The preparation erases the target (the machine is in `installing` or `failed`): the request carries `discard_target`. The bit goes
    /// out only through `makePlan()`, which the destructive button of the sheet (the confirmation of the user) calls.
    let discardsTarget: Bool
    var asksAccount: Bool { WindowsInstallRules.asksAccount(mode: mode, manualAccount: manualAccount) }
    @Published var userName = ""
    @Published var password = ""
    @Published var passwordConfirmation = ""
    @Published private(set) var isoURL: URL?
    @Published private(set) var isoProblem: String?
    private var scopedAccess: URL?
    private let pickISO: () -> URL?

    /// The new bookmark for `boot_media`, set when the user chose the ISO again or the stored bookmark was stale; written by the executor after
    /// the preparation succeeded (best effort: the machine starts from `install/media.raw`, not from the ISO).
    private(set) var replacementBookmark: Data?
    private let makeBookmark: (URL) throws -> Data

    /// `resolveBookmark` (the URL and whether the bookmark is stale) and `makeBookmark` are injected so that the tests need no real bookmark.
    init(
        bundleURL: URL, config: BundleConfig, mode: InstallMode, discardsTarget: Bool = false, pickISO: @escaping () -> URL? = { nil },
        resolveBookmark: (Data) -> (url: URL, stale: Bool)? = InstallRetryModel.resolve(bookmark:),
        makeBookmark: @escaping (URL) throws -> Data = { try $0.bookmarkData(options: [.withSecurityScope], includingResourceValuesForKeys: nil, relativeTo: nil) }
    ) {
        self.bundleURL = bundleURL
        self.config = config
        self.mode = mode
        self.discardsTarget = discardsTarget
        self.pickISO = pickISO
        self.makeBookmark = makeBookmark
        if let data = config.bootMedia, let resolved = resolveBookmark(data) {
            adopt(resolved.url)
            // A stale bookmark still resolves; the next resolution may not: it is made again from the file that was found.
            if resolved.stale { replacementBookmark = try? makeBookmark(resolved.url) }
        }
    }

    deinit { scopedAccess?.stopAccessingSecurityScopedResource() }

    static func resolve(bookmark: Data) -> (url: URL, stale: Bool)? {
        for options: URL.BookmarkResolutionOptions in [[.withSecurityScope, .withoutUI], [.withoutUI]] {
            var stale = false
            if let url = try? URL(resolvingBookmarkData: bookmark, options: options, relativeTo: nil, bookmarkDataIsStale: &stale) { return (url, stale) }
        }
        return nil
    }

    private func adopt(_ url: URL) {
        scopedAccess?.stopAccessingSecurityScopedResource()
        scopedAccess = url.startAccessingSecurityScopedResource() ? url : nil
        isoURL = url
        isoProblem = nil
    }

    /// "Choose…": the file the user chose goes to `boot_media` after the preparation (the old bookmark names a file that is gone or another one).
    func chooseISO() {
        guard let url = pickISO() else { return }
        adopt(url)
        do {
            replacementBookmark = try makeBookmark(url)
            isoProblem = nil
        } catch {
            replacementBookmark = nil
            isoProblem = "\(error)"
        }
    }

    /// What stands in the way of the confirmation: the ISO and, for the unattended mode, the account.
    var issues: [String] {
        var result: [String] = []
        guard let url = isoURL else {
            return [AppLocalization.string("create.iso-missing", defaultValue: "Choose the Windows installation ISO file.")]
        }
        if let message = CreateMachineModel.isoMessage(for: url) { result.append(message) }
        if asksAccount {
            result += InstallCredentialMessages.problems(user: userName, password: password, confirmation: passwordConfirmation)
        }
        return result
    }

    var canConfirm: Bool { issues.isEmpty }

    /// The plan of the new preparation. The password goes into a `ControlV2Secret` and out of the fields of the model at once.
    func makePlan() -> CreateMachinePlan? {
        guard canConfirm, let isoURL else { return nil }
        let secret = asksAccount ? ControlV2Secret.utf8(of: password) : nil
        let install = CreateMachineInstallPlan(
            mode: mode, manualAccount: manualAccount, isoURL: isoURL, user: asksAccount ? userName : "", password: secret,
            discardTarget: discardsTarget)
        clearCredentials()
        var plan = CreateMachinePlan(
            bundleURL: bundleURL, config: config, creationConfigure: config.controlConfigure(), disk: nil, install: install, reprepare: true)
        plan.newBootMedia = replacementBookmark
        return plan
    }

    func clearCredentials() {
        password = ""
        passwordConfirmation = ""
    }
}

struct InstallRetrySheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @StateObject private var retry: InstallRetryModel
    @State private var executor: CreateMachineExecutor?

    init(machine: MachineController, model: LibraryModel) {
        self.machine = machine
        self.model = model
        _retry = StateObject(wrappedValue: InstallRetryModel(
            bundleURL: machine.entry.bundleURL,
            // The configuration of the machine; a fallback names the disk too (a configuration without `disks` would be `invalid_config`).
            config: machine.config ?? WindowsInstallRules.bundleConfig(
                name: machine.displayName, memoryMiB: BundleConfigLimits.windowsMinMemoryMiB, bootMedia: nil),
            mode: machine.installMode, discardsTarget: machine.installStatus?.needsDiscardConfirmation ?? false,
            pickISO: CreateMachineWizard.pickISOWithPanel))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let executor {
                InstallRetryProgressView(executor: executor, onClose: { retry.clearCredentials(); close() })
            } else {
                form
            }
        }
        .padding(20)
        .frame(width: 480)
        .interactiveDismissDisabled(executor != nil)
        .onDisappear { retry.clearCredentials() }
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(restarting
                ? AppLocalization.format("install.restart-title", defaultValue: "Start the installation of “%@” over?", arguments: [machine.displayName])
                : AppLocalization.format("install.retry-title", defaultValue: "Repeat the installation of “%@”?", arguments: [machine.displayName]))
                .font(.headline)
            Text(restarting
                ? AppLocalization.string(
                    "install.restart-warning",
                    defaultValue: "Setup is in progress on this machine. Starting over erases the target disk: everything Setup has written there is lost. The installation medium is prepared again; this takes minutes.")
                : AppLocalization.string(
                    "install.retry-warning",
                    defaultValue: "The installation starts from the beginning: the disk of the machine is erased and everything installed on it is lost. The installation medium is prepared again; this takes minutes."))
                .font(.callout).fixedSize(horizontal: false, vertical: true)
            if machine.installMode == .manual { ManualInstallWarningsView(withAccount: retry.asksAccount) }
            HStack {
                Button(AppLocalization.string("wizard.iso-choose", defaultValue: "Choose…")) { retry.chooseISO() }
                Text(retry.isoURL?.lastPathComponent ?? AppLocalization.string("wizard.iso-none", defaultValue: "No file chosen"))
                    .lineLimit(1).truncationMode(.middle)
            }
            if retry.asksAccount {
                TextField(AppLocalization.string("wizard.account-user", defaultValue: "User name"), text: $retry.userName).textFieldStyle(.roundedBorder)
                SecureField(AppLocalization.string("wizard.account-password", defaultValue: "Password"), text: $retry.password).textFieldStyle(.roundedBorder)
                SecureField(AppLocalization.string("wizard.account-password-confirm", defaultValue: "Repeat the password"), text: $retry.passwordConfirmation)
                    .textFieldStyle(.roundedBorder)
                Text(AppLocalization.string("install.retry-password-note", defaultValue: "The password is asked again: the app does not keep it."))
                    .font(.caption).foregroundColor(.secondary)
            }
            ForEach(Array(retry.issues.enumerated()), id: \.offset) { _, issue in
                Text(issue).font(.callout).foregroundColor(.red).fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button(AppLocalization.string("Отмена", defaultValue: "Cancel"), role: .cancel) { retry.clearCredentials(); close() }
                    .keyboardShortcut(.cancelAction)
                Button(restarting
                    ? AppLocalization.string("install.restart-confirm", defaultValue: "Erase and Start Over")
                    : AppLocalization.string("install.retry-confirm", defaultValue: "Erase and Install Again"), role: .destructive) { confirm() }
                    .disabled(!retry.canConfirm || !machine.canRetryInstall)
            }
        }
    }

    /// A manual installation in progress (`installing`): "Начать заново" instead of "Повторить".
    private var restarting: Bool { machine.installStatus == .manualInstalling }

    private func confirm() {
        guard let plan = retry.makePlan() else { return }
        let executor = CreateMachineExecutor(plan: plan, vmhost: model.vmhost)
        self.executor = executor
        executor.start()
    }

    private func close() {
        model.pendingInstallRetry = nil
        machine.refreshInstallStatus()
    }
}

private struct InstallRetryProgressView: View {
    @ObservedObject var executor: CreateMachineExecutor
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(AppLocalization.string("install.retry-running", defaultValue: "Preparing the installation")).font(.headline)
            switch executor.phase {
            case .idle, .running:
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(executor.installPhase.flatMap(InstallPresentation.bannerText)
                         ?? AppLocalization.string("create.stage.preparing_install", defaultValue: "Preparing the installation…"))
                }
                if let progress = executor.progress, progress.total > 0 {
                    ProgressView(value: Double(min(progress.completed, progress.total)), total: Double(progress.total))
                }
                if executor.allowsCancel {
                    HStack { Spacer(); Button(AppLocalization.string("install.cancel-preparation", defaultValue: "Cancel Preparation")) { executor.cancel() } }
                }
            case .succeeded:
                Text(AppLocalization.string("install.retry-done", defaultValue: "The installation is prepared. Start the machine to begin."))
                HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction) }
            case .failed(let failure):
                Text(failure.headline).foregroundColor(.red).textSelection(.enabled)
                Text(failure.hint).font(.callout).foregroundColor(.secondary).textSelection(.enabled)
                HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction) }
            }
        }
    }
}

// MARK: "Завершить установку" (manual mode)

struct InstallFinishSheet: View {
    @ObservedObject var machine: MachineController
    @ObservedObject var model: LibraryModel
    @State private var executor: CreateMachineExecutor?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let executor {
                InstallFinishProgressView(executor: executor, onClose: close)
            } else {
                Text(AppLocalization.format("install.finish-title", defaultValue: "Finish the installation of “%@”?", arguments: [machine.displayName]))
                    .font(.headline)
                Text(AppLocalization.string(
                    "install.finish-explanation",
                    defaultValue: "Do this when Windows has started from its own disk and works. The installation medium will be ejected and deleted from the machine folder; after that the installation cannot be resumed."))
                    .font(.callout).fixedSize(horizontal: false, vertical: true)
                Text(AppLocalization.string(
                    "install.finish-check",
                    defaultValue: "The app first checks that the disk holds the boot files of an installed system. If it does not, nothing is changed."))
                    .font(.caption).foregroundColor(.secondary).fixedSize(horizontal: false, vertical: true)
                ForEach(Array(InstallWarnings.finishLines().enumerated()), id: \.offset) { _, line in
                    Text("• " + line).font(.callout).fixedSize(horizontal: false, vertical: true)
                }
                HStack {
                    Spacer()
                    Button(AppLocalization.string("Отмена", defaultValue: "Cancel"), role: .cancel) { close() }.keyboardShortcut(.cancelAction)
                    Button(AppLocalization.string("install.finish-confirm", defaultValue: "Finish Installation")) { confirm() }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!machine.canFinishManualInstall)
                }
            }
        }
        .padding(20)
        .frame(width: 460)
        .interactiveDismissDisabled(executor != nil)
    }

    private func confirm() {
        guard let config = machine.config else { return }
        let plan = CreateMachinePlan(
            bundleURL: machine.entry.bundleURL, config: config, creationConfigure: config.controlConfigure(), disk: nil, install: nil,
            reprepare: false, finishInstall: true)
        let executor = CreateMachineExecutor(plan: plan, vmhost: model.vmhost)
        self.executor = executor
        executor.start()
    }

    private func close() {
        model.pendingInstallFinish = nil
        // The medium is gone from `config.plist` once the installation is completed (D1, D2 of ADR-0034).
        _ = machine.reconcileCompletedInstall()
        machine.refreshInstallStatus()
    }
}

private struct InstallFinishProgressView: View {
    @ObservedObject var executor: CreateMachineExecutor
    let onClose: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            switch executor.phase {
            case .idle, .running:
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(AppLocalization.string("install.finish-running", defaultValue: "Checking the disk and ejecting the medium…"))
                }
            case .succeeded:
                Text(AppLocalization.string("install.finish-done", defaultValue: "The installation is finished. The medium was removed."))
                HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction) }
            case .failed(let failure):
                Text(failure.headline).foregroundColor(.red).textSelection(.enabled)
                Text(failure.hint).font(.callout).foregroundColor(.secondary).textSelection(.enabled)
                HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction) }
            }
        }
    }
}
