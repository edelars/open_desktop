import Darwin
import Foundation

// The rules of the profile `windows-x64` that the application (the creation wizard, "Повторить установку") and `odctl` (`create`,
// `finish-install`) share. Each of them used to keep its own copy; here is the one place, in `ODShared`, where the tests of `odctl` logic can reach it.

public enum WindowsInstallRules {
    /// Whether the account of the wizard is asked and sent: the unattended mode always, the manual one when `manualAccount` is `local`.
    public static func asksAccount(mode: InstallMode, manualAccount: ManualAccount) -> Bool {
        mode == .unattended || manualAccount == .local
    }

    /// THE place that builds the `PREPARE_INSTALL` of a creation and of a retry: manual (`flags` bit 0, `edition_index` 0) with or without the
    /// account, or unattended. `password` is wiped by the caller after the send.
    /// `discardTarget`: the user confirmed that the target disk is erased (a new preparation from `installing` or `failed`).
    public static func prepareRequest(mode: InstallMode, manualAccount: ManualAccount, user: String, password: ControlV2Secret?,
                                      discardTarget: Bool = false) -> ControlV2PrepareInstall {
        let secret = password ?? ControlV2Secret(bytes: [])
        let request: ControlV2PrepareInstall
        switch (mode, manualAccount) {
        case (.manual, .none): request = .manualWithoutAccount()
        case (.manual, .local): request = .manual(user: Array(user.utf8), password: secret)
        case (.unattended, _): request = ControlV2PrepareInstall(user: Array(user.utf8), password: secret)
        }
        return discardTarget ? request.confirmingDiscard() : request
    }

    /// Whether a new preparation of a machine in `phase` erases the target and so needs the confirmation of the user (`discard_target`).
    public static func needsDiscardConfirmation(phase: InstallPhase) -> Bool { phase == .installing || phase == .failed }
    public static func needsDiscardConfirmation(phase: InstallState.Phase) -> Bool { phase == .installing || phase == .failed }

    public enum AccountOptionsProblem: Error, Equatable {
        /// Exactly one of `--user` and `--password-file` (CLI.md 4.1): exit 2.
        case oneOfTwo
    }

    /// `odctl create --mode manual`: both options give the local account (variant V2), none gives no account (V0/V1), one is an error. (The
    /// wizard keeps `ManualAccount.default`.)
    public static func manualAccount(hasUser: Bool, hasPasswordFile: Bool) throws -> ManualAccount {
        switch (hasUser, hasPasswordFile) {
        case (true, true): return .local
        case (false, false): return .none
        default: throw AccountOptionsProblem.oneOfTwo
        }
    }

    public enum ISOProblem: Equatable {
        case notAFile
        case unreadable
        case empty
    }

    /// The ISO of the installation: a regular file (a link is followed, as `open` does), readable, not empty.
    public static func isoProblem(path: String) -> ISOProblem? {
        var info = stat()
        guard stat(path, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG else { return .notAFile }
        guard access(path, R_OK) == 0 else { return .unreadable }
        guard info.st_size > 0 else { return .empty }
        return nil
    }

    /// The `config.plist` of a Windows machine at creation (VM_BUNDLE 5.1): the disk `disks/system.raw` and the bookmark of the ISO.
    public static func bundleConfig(name: String, memoryMiB: Int, bootMedia: Data?, vcpuCount: Int = BundleConfigLimits.windowsDefaultVcpuCount) -> BundleConfig {
        var config = BundleConfig(name: name, machineProfile: .windowsX64)
        config.memoryMiB = memoryMiB
        config.vcpuCount = vcpuCount
        config.disks = [BundleDisk(location: .inBundle(name: BundleConfigLimits.windowsDiskName))]
        config.bootMedia = bootMedia
        return config
    }
}

/// The words for a `failure.code` of an installation: one table, read by the application (localization key and English default) and by
/// `odctl` (Russian).
public enum InstallFailureText {
    public struct Text: Equatable {
        public let key: String
        public let english: String
        public let russian: String
    }

    public static func text(forCode code: String) -> Text? {
        switch code {
        case "host_stop": return Text(key: "install.reason-host-stop", english: "stopped before it finished", russian: "установка остановлена до конца")
        case "runner_exited", "runner_unavailable":
            return Text(key: "install.reason-runner-exited", english: "the installation process ended unexpectedly",
                        russian: "процесс установки завершился неожиданно")
        case "stop_not_shutdown":
            return Text(key: "install.reason-stop-not-shutdown", english: "the guest stopped without shutting down", russian: "гость остановился без выключения")
        case "budget_exhausted": return Text(key: "install.reason-budget", english: "the execution budget ran out", russian: "исчерпан лимит выполнения")
        case "reset_limit_exhausted":
            return Text(key: "install.reason-reset-limit", english: "too many guest restarts", russian: "слишком много перезапусков гостя")
        case "marker_invalid":
            return Text(key: "install.reason-marker", english: "the completion marker is missing or invalid", russian: "признак завершения отсутствует или неверен")
        default: return nil
        }
    }
}
