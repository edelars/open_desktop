import Foundation
import ODShared
import ODLocalization

// What the library row and the machine window say about the installation of Windows (ADR-0034, INSTALL_MESSAGES.md). Pure functions of the
// file `install/state.json` (read only), the live `INSTALL_PHASE` of a running VMHost and the mode. No UI framework.
//
// The mode of a machine is the `mode` of `install/state.json` (schema 2; a schema 1 file is `unattended`).

enum InstallMachineStatus: Equatable {
    /// `prepared`: the medium is ready, the guest has not run.
    case prepared
    /// `installing`; `restarts` is the number of guest resets of this attempt ("загрузка k" is `restarts + 1`).
    case installing(restarts: Int)
    /// Manual mode: Setup runs in the machine window and the medium stays attached until the user finishes the installation.
    case manualInstalling
    /// `completed`: the installation is done (the file stays only until the next `START`).
    case installed
    case failed(code: String?, message: String?)
    /// A `state.json` that is not readable under the strict rules, or newer than this application.
    case unreadable
    case newer
}

extension InstallMachineStatus {
    /// The status of a bundle, or `nil` when there is nothing to say (no `install/state.json`: not an installation in progress).
    static func make(read: InstallStateRead, live: ControlV2InstallPhase? = nil) -> InstallMachineStatus? {
        switch read {
        case .absent: return nil
        case .newer: return .newer
        case .unreadable: return .unreadable
        case .state(let state):
            switch state.phase {
            case .prepared: return .prepared
            case .installing:
                if state.mode == .manual { return .manualInstalling }
                let restarts = max(state.restarts, Int(live?.installPhase == .installing ? live?.restarts ?? 0 : 0))
                return .installing(restarts: restarts)
            case .completed: return .installed
            case .failed: return .failed(code: state.failure?.code, message: state.failure?.message)
            }
        }
    }

    var text: String {
        switch self {
        case .prepared:
            return AppLocalization.string("install.status-prepared", defaultValue: "Installation prepared")
        case .installing(let restarts):
            return AppLocalization.format("install.status-installing", defaultValue: "Installing, boot %ld", arguments: [restarts + 1])
        case .manualInstalling:
            return AppLocalization.string("install.status-manual", defaultValue: "Manual installation in progress")
        case .installed:
            return AppLocalization.string("install.status-installed", defaultValue: "Installed")
        case .failed(let code, _):
            let reason = code.flatMap(InstallMachineStatus.reasonText(code:))
                ?? AppLocalization.string("install.reason-unknown", defaultValue: "unknown reason")
            return AppLocalization.format("install.status-failed", defaultValue: "Installation failed: %@", arguments: [reason])
        case .unreadable:
            return AppLocalization.string("install.status-unreadable", defaultValue: "Installation state is unreadable")
        case .newer:
            return AppLocalization.string("install.status-newer", defaultValue: "Installation is newer than this app")
        }
    }

    /// `failure.code` of `state.json` in words (lower case, for "ошибка: …").
    static func reasonText(code: String) -> String? {
        InstallFailureText.text(forCode: code).map { AppLocalization.string($0.key, defaultValue: $0.english) }
    }

    /// "Повторить установку" is offered for a failed installation and a prepared one that was never started (a new preparation); for a manual
    /// installation in progress it is "Начать заново" (INSTALL_MESSAGES.md 2: the target is recreated empty; the sheet says so and asks).
    var offersRetry: Bool {
        switch self {
        case .failed, .prepared, .manualInstalling: return true
        default: return false
        }
    }

    /// A new preparation erases the target (`failed`, and `installing` of the manual mode): it needs the confirmation of the user, which the
    /// request carries as `discard_target`. A `prepared` machine has nothing on the target.
    var needsDiscardConfirmation: Bool {
        switch self {
        case .failed, .manualInstalling: return true
        default: return false
        }
    }

    /// Manual mode (seam): "Завершить установку (извлечь носитель)" while the medium is attached.
    var offersFinishManualInstall: Bool { self == .manualInstalling }

    /// Whether the machine may be started to run the installation (`START` with `prepared`).
    var allowsInstallStart: Bool {
        switch self {
        case .prepared, .manualInstalling: return true
        default: return false
        }
    }
}

enum InstallPresentation {
    static let stepNames: [UInt32: (key: String, english: String)] = [
        1: ("install.step-reading-iso", "Reading the ISO"),
        2: ("install.step-converting-media", "Converting the installation media"),
        3: ("install.step-verifying-media", "Verifying the media"),
        4: ("install.step-payload-disk", "Creating the payload disk"),
        5: ("install.step-nvram", "Preparing firmware settings"),
        6: ("install.step-finalizing", "Finishing"),
    ]

    /// The line of the machine window for an `INSTALL_PHASE` event. A snapshot of `none` says nothing.
    static func bannerText(_ event: ControlV2InstallPhase) -> String? {
        guard let phase = event.installPhase else { return nil }
        switch phase {
        case .absent: return nil
        case .preparing:
            let step = stepNames[event.step].map { AppLocalization.string($0.key, defaultValue: $0.english) } ?? ""
            return AppLocalization.format("install.banner-preparing", defaultValue: "Preparing the installation: %@", arguments: [step])
        case .prepared:
            return AppLocalization.string("install.status-prepared", defaultValue: "Installation prepared")
        case .installing:
            return AppLocalization.format("install.status-installing", defaultValue: "Installing, boot %ld", arguments: [Int(event.restarts) + 1])
        case .completed:
            return AppLocalization.string("install.banner-completed", defaultValue: "Windows is installed")
        case .failed:
            let reason = event.failureReason.flatMap { InstallMachineStatus.reasonText(code: $0.code) }
                ?? AppLocalization.string("install.reason-unknown", defaultValue: "unknown reason")
            return AppLocalization.format("install.status-failed", defaultValue: "Installation failed: %@", arguments: [reason])
        }
    }
}


/// The warnings of a manual installation (the review of the contracts, part 2): shown in the wizard and in the confirmation of "Завершить установку".
enum InstallWarnings {
    /// Wizard and retry: what the user must know before the manual installation starts. `withAccount`: the password goes to the medium.
    static func manualLines(withAccount: Bool) -> [String] {
        var lines = [
            AppLocalization.string(
                "install.warning-oobe-network",
                defaultValue: "Without a network connection, Windows may insist on creating a local account in its own setup wizard (OOBE)."),
            AppLocalization.string(
                "install.warning-input-unverified",
                defaultValue: "Keyboard and mouse input under Windows is not verified yet (ISSUE-808): the setup window may not react to input."),
            AppLocalization.string(
                "install.warning-choose-empty-disk",
                defaultValue: "In Windows Setup choose the empty 64 GB disk, not the installation medium."),
            AppLocalization.string(
                "install.warning-tpm", defaultValue: "The state of the virtual TPM is stored unprotected in the machine folder."),
        ]
        if withAccount {
            lines.insert(AppLocalization.string(
                "install.warning-password-on-media",
                defaultValue: "The password of the account stays on the installation medium until you choose Finish Installation."), at: 2)
        }
        return lines
    }

    /// The confirmation of "Завершить установку": the check passes already after the first phase of Setup.
    static func finishLines() -> [String] {
        [
            AppLocalization.string(
                "install.warning-finish-desktop",
                defaultValue: "The check passes already after the first phase of Setup. Finish only when you have seen the Windows desktop."),
            AppLocalization.string(
                "install.warning-finish-unproven",
                defaultValue: "The command does not prove that the system boots or that the first setup is complete."),
        ]
    }
}
