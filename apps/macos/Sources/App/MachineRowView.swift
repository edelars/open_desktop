import SwiftUI
import ODLocalization

/// One row of the library (S11-06b): name, profile, state, memory. The state is the one `MachineController` keeps from the events; the
/// row never infers it. Test-only profiles say so: there is no guest.
struct MachineRowView: View {
    @ObservedObject var machine: MachineController
    let hasIdentityConflict: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Circle()
                .fill(stateColor)
                .frame(width: 10, height: 10)
                .padding(.top, 5)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 3) {
                HStack(alignment: .firstTextBaseline) {
                    Text(machine.displayName).font(.headline)
                    Spacer()
                    Text(stateLabel)
                        .font(.subheadline)
                        .foregroundColor(stateColor)
                        .accessibilityIdentifier("machine-state")
                }
                if let config = machine.config {
                    Text("\(MachinePresentation.profileText(config.machineProfile)) · \(MachinePresentation.memoryText(mib: config.memoryMiB))")
                        .font(.caption)
                        .foregroundColor(.secondary)
                } else if case .config(let state) = machine.bundleStatus, let issue = state.issue {
                    Text(AppLocalization.string("machine.configuration_attention", defaultValue: "The machine configuration needs attention."))
                        .font(.caption).foregroundColor(.secondary)
                    DisclosureGroup(AppLocalization.string("Подробности", defaultValue: "Details")) {
                        Text(issue.description).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                    }
                    .font(.caption)
                }
                if hasIdentityConflict {
                    Text(AppLocalization.string("Тот же идентификатор, что у другой машины в списке (копия каталога). Они не объединены.", defaultValue: "This machine has the same ID as another list entry (a copied folder). They are treated separately."))
                        .font(.caption)
                        .foregroundColor(.orange)
                }
                if let notice = machine.notice {
                    Text(notice.text).font(.caption).foregroundColor(.red).textSelection(.enabled)
                        .accessibilityIdentifier("machine-notice")
                    if let hint = notice.hint {
                        Text(hint).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                    }
                    if let details = notice.details {
                        DisclosureGroup(AppLocalization.string("Подробности", defaultValue: "Details")) {
                            Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                        }
                        .font(.caption)
                    }
                    if !notice.actions.isEmpty {
                        HStack(spacing: 8) {
                            ForEach(notice.actions, id: \.self) { action in noticeButton(action) }
                        }
                    }
                }
                if let logNote = machine.logNote {
                    Text(logNote).font(.caption2).foregroundColor(.secondary).accessibilityIdentifier("machine-log-note")
                }
                if let query = machine.lastQueryText {
                    Text(query).font(.caption2).foregroundColor(.secondary)
                }
            }
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
    }

    /// The buttons of a line (S11-11): start again, show the log, end the process. Each does one thing and only when the user presses it.
    @ViewBuilder
    private func noticeButton(_ action: MachineNoticeAction) -> some View {
        switch action {
        case .restart:
            Button(AppLocalization.string("Запустить снова", defaultValue: "Start Again")) { machine.start() }
                .disabled(!machine.allows(.start))
                .accessibilityIdentifier("machine-restart")
        case .showLog:
            Button(AppLocalization.string("Показать лог", defaultValue: "Show Log")) { machine.showLog() }
                .accessibilityIdentifier("machine-show-log")
        case .terminateProcess:
            Button(AppLocalization.string("Завершить процесс", defaultValue: "Terminate Process")) { machine.terminateProcess() }
                .disabled(!machine.canTerminateProcess)
                .accessibilityIdentifier("machine-terminate-process")
        }
    }

    /// A bundle that cannot be read is shown by its class (incompatible, damaged, missing); otherwise by the event-driven state.
    private var stateLabel: String {
        MachinePresentation.bundleText(machine.bundleStatus) ?? MachinePresentation.stateText(machine.runState)
    }

    private var stateColor: Color {
        if MachinePresentation.bundleText(machine.bundleStatus) != nil { return .orange }
        switch machine.runState {
        case .running: return .green
        case .paused: return .yellow
        case .starting, .shuttingDown: return .blue
        case .failed: return .red
        case .stopped: return .gray
        }
    }
}
