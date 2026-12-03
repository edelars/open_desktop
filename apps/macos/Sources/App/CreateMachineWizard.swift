import ODShared
import SwiftUI
import ODLocalization

/// The sheet "Создать машину" (S11-08b). The steps, their checks and the limits are `CreateMachineModel` (S11-08a); the execution of the
/// plan and the rollback are `CreateMachineExecutor`. This file only shows them. "Отмена" at any step before "Создать" creates nothing:
/// the model creates nothing before `confirm()`. While the machine is being created the sheet cannot be closed.
struct CreateMachineWizard: View {
    let library: LibraryModel
    @StateObject private var model: CreateMachineModel
    @State private var executor: CreateMachineExecutor?
    let onClose: () -> Void

    init(library: LibraryModel, onClose: @escaping () -> Void) {
        self.library = library
        self.onClose = onClose
        _model = StateObject(wrappedValue: CreateMachineModel(environment: .standard(defaultDirectory: library.catalog.defaultDirectory)))
    }

    var body: some View {
        Group {
            if let executor {
                CreateMachineProgressView(executor: executor, library: library, onClose: onClose)
            } else {
                editor
            }
        }
        .padding(20)
        .frame(width: 520)
        .interactiveDismissDisabled(executor != nil)
    }

    // MARK: steps

    private var editor: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(AppLocalization.string("Создать VM", defaultValue: "Create VM")).font(.title3).bold()
            Text(AppLocalization.format(
                "wizard.step", defaultValue: "Step %d of %d: %@",
                arguments: [Int32(model.currentStep.rawValue + 1), Int32(CreateMachineStep.allCases.count), title(of: model.currentStep)]))
                .font(.caption)
                .foregroundColor(.secondary)
            stepBody
                .frame(maxWidth: .infinity, alignment: .topLeading)
                .frame(minHeight: 200, alignment: .top)
            ForEach(Array(model.issues(for: model.currentStep).enumerated()), id: \.offset) { _, issue in
                Text(issue.message)
                    .font(.callout)
                    .foregroundColor(issue.severity == .error ? .red : .orange)
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)
            }
            HStack {
                Button(AppLocalization.string("Отмена", defaultValue: "Cancel"), role: .cancel) {
                    model.cancel() // nothing was created: there is nothing to remove
                    onClose()
                }
                .keyboardShortcut(.cancelAction)
                Spacer()
                Button(AppLocalization.string("Назад", defaultValue: "Back")) { model.back() }.disabled(model.currentStep == .name)
                if model.currentStep == .summary {
                    Button(AppLocalization.string("Создать", defaultValue: "Create")) { confirm() }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!model.canConfirm)
                } else {
                    Button(AppLocalization.string("Далее", defaultValue: "Next")) { model.advance() }
                        .keyboardShortcut(.defaultAction)
                        .disabled(!model.canAdvance)
                }
            }
        }
    }

    private func title(of step: CreateMachineStep) -> String {
        switch step {
        case .name: return AppLocalization.string("wizard.step_name.name", defaultValue: "name")
        case .profile: return AppLocalization.string("wizard.step_name.profile", defaultValue: "profile")
        case .memory: return AppLocalization.string("wizard.step_name.memory", defaultValue: "memory")
        case .disk: return AppLocalization.string("wizard.step_name.disk", defaultValue: "disk")
        case .summary: return AppLocalization.string("wizard.step_name.summary", defaultValue: "summary")
        }
    }

    @ViewBuilder private var stepBody: some View {
        switch model.currentStep {
        case .name: nameStep
        case .profile: profileStep
        case .memory: memoryStep
        case .disk: diskStep
        case .summary: summaryStep
        }
    }

    private var nameStep: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Имя VM", defaultValue: "VM Name")).font(.headline)
            TextField(AppLocalization.string("Например, Тест", defaultValue: "For example, Test"), text: $model.name)
                .textFieldStyle(.roundedBorder)
                .onSubmit { model.advance() }
            Text(AppLocalization.format("wizard.bundle_path", defaultValue: "VM folder: %@", arguments: [model.bundleURL.path]))
                .font(.caption).foregroundColor(.secondary).textSelection(.enabled)
        }
    }

    private var profileStep: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Профиль", defaultValue: "Profile")).font(.headline)
            Picker(AppLocalization.string("Профиль", defaultValue: "Profile"), selection: $model.profile) {
                ForEach(model.profileChoices, id: \.profile) { choice in
                    Text("\(choice.title) (\(choice.detail))").tag(choice.profile)
                }
            }
            .pickerStyle(.radioGroup)
            .labelsHidden()
            Text(AppLocalization.string("Оба профиля тестовые: гостевой системы в них нет, VM показывает тестовую картинку.", defaultValue: "Both profiles are for testing: they contain no guest OS and show a test image."))
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }

    private var memoryStep: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Память", defaultValue: "Memory")).font(.headline)
            HStack {
                TextField(AppLocalization.string("МиБ", defaultValue: "MiB"), value: $model.memoryMiB, format: .number.grouping(.never))
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 100)
                Text(AppLocalization.string("МиБ", defaultValue: "MiB"))
                Stepper("", value: $model.memoryMiB, step: 256).labelsHidden() // no `in:` range: a value outside is an error, not a silent change
            }
            Text(AppLocalization.format(
                "wizard.memory_range", defaultValue: "Allowed: %d to %d MiB (no more than half the computer's memory). Default: %d MiB.",
                arguments: [Int32(BundleConfigLimits.minMemoryMiB),
                            Int32(min(BundleConfigLimits.maxMemoryMiB, model.hostMemoryLimitMiB)),
                            Int32(BundleConfigLimits.defaultMemoryMiB)]))
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }

    /// The capacity of the disk in whole GiB: no fraction, so the byte count is a multiple of 512 and nothing is rounded silently.
    private var capacityGiB: Binding<Int> {
        Binding(
            get: { Int(clamping: model.diskCapacityBytes >> 30) },
            set: { value in
                let (bytes, overflow) = UInt64(clamping: max(value, 0)).multipliedReportingOverflow(by: 1 << 30)
                // An overflow is shown as the error "больше предела", not corrected.
                model.diskCapacityBytes = overflow ? UInt64.max : bytes
            })
    }

    private var diskStep: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Диск", defaultValue: "Disk")).font(.headline)
            Toggle(AppLocalization.string("Создать RAW-диск", defaultValue: "Create RAW disk"), isOn: $model.diskEnabled)
            HStack {
                TextField(AppLocalization.string("ГиБ", defaultValue: "GiB"), value: capacityGiB, format: .number.grouping(.never))
                    .textFieldStyle(.roundedBorder)
                    .frame(width: 100)
                Text(AppLocalization.string("ГиБ", defaultValue: "GiB"))
            }
            .disabled(!model.diskEnabled)
            if let available = model.availableSpaceBytes {
                Text(AppLocalization.format("wizard.free_space", defaultValue: "Free space on the VM folder volume: %@.",
                                            arguments: [CreateMachineModel.format(available)])).font(.caption)
            } else {
                Text(AppLocalization.string("Свободное место на томе узнать не удалось.", defaultValue: "Could not determine the free space on the volume.")).font(.caption)
            }
            Text(AppLocalization.string(
                "wizard.sparse_disk_note",
                defaultValue: "The machine process creates the disk image. We expect the file to be sparse and not to use its full capacity immediately (unverified assumption); if there is not enough space, the machine process will refuse and no disk will be created."))
                .font(.caption)
                .foregroundColor(.secondary)
            Text(AppLocalization.string("wizard.disk_unavailable", defaultValue: "VMs with disks cannot start in this version: startup will be refused until stage 9."))
                .font(.caption)
                .foregroundColor(.secondary)
        }
    }

    private var summaryStep: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(AppLocalization.string("Сводка", defaultValue: "Summary")).font(.headline)
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 12, verticalSpacing: 4) {
                ForEach(Array(model.summaryLines().enumerated()), id: \.offset) { _, line in
                    GridRow {
                        Text(line.label).foregroundColor(.secondary)
                        Text(line.value).textSelection(.enabled)
                    }
                }
            }
            .font(.callout)
        }
    }

    private func confirm() {
        guard let plan = model.confirm() else { return }
        let executor = CreateMachineExecutor(plan: plan, vmhost: library.vmhost)
        self.executor = executor
        executor.start()
    }
}

/// The creation in progress, its result and the way out of a failure: "Повторить" (only after `busy` at the write of `config.plist`),
/// "Удалить частично созданную машину…" (after a confirmation that names what goes and what stays) and "Закрыть".
struct CreateMachineProgressView: View {
    @ObservedObject var executor: CreateMachineExecutor
    let library: LibraryModel
    let onClose: () -> Void
    @State private var confirmingRollback = false
    @State private var opened = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text(AppLocalization.string("Создание VM", defaultValue: "Creating VM")).font(.title3).bold()
            content
        }
        .onChange(of: executor.phase) { _, phase in finish(phase) }
        .onAppear { finish(executor.phase) }
    }

    @ViewBuilder private var content: some View {
        switch executor.phase {
        case .idle, .running:
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(stageText)
            }
            if let progress = executor.progress, progress.total > 0 {
                ProgressView(value: Double(min(progress.completed, progress.total)), total: Double(progress.total))
                Text(AppLocalization.format("wizard.progress", defaultValue: "%@ of %@",
                                            arguments: [CreateMachineModel.format(progress.completed), CreateMachineModel.format(progress.total)])).font(.caption)
            }
        case .succeeded:
            Text(AppLocalization.string("VM создана и добавлена в список.", defaultValue: "The VM was created and added to the list."))
            HStack { Spacer(); Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction) }
        case .failed(let failure):
            failureView(failure)
        }
    }

    private var stageText: String {
        switch executor.phase {
        case .running(.directories), .idle:
            return AppLocalization.string("create.stage.directories", defaultValue: "Creating the machine folders…")
        case .running(.startingHost):
            return AppLocalization.string("create.stage.starting_host", defaultValue: "Starting the machine process…")
        case .running(.configuring):
            return AppLocalization.string("create.stage.configuring", defaultValue: "Sending the configuration…")
        case .running(.preparingDisk):
            return AppLocalization.string("create.stage.preparing_disk", defaultValue: "Creating the disk image…")
        case .running(.stopping):
            return AppLocalization.string("create.stage.stopping", defaultValue: "Stopping the machine process…")
        case .running(.writingConfig):
            return AppLocalization.string("create.stage.writing_config", defaultValue: "Writing the machine configuration…")
        default: return ""
        }
    }

    private func failureView(_ failure: CreateMachineFailure) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(failure.headline).foregroundColor(.red).textSelection(.enabled)
            Text(failure.hint).font(.callout).foregroundColor(.secondary).textSelection(.enabled)
            if let details = failure.details {
                DisclosureGroup(AppLocalization.string("Подробности", defaultValue: "Details")) {
                    Text(details).font(.caption2).foregroundColor(.secondary).textSelection(.enabled)
                }
                .font(.caption)
            }
            if let outcome = executor.rollbackOutcome {
                Text(Self.rollbackText(outcome)).font(.callout).textSelection(.enabled)
            }
            HStack {
                Spacer()
                if failure.canRetry {
                    Button(AppLocalization.string("Повторить", defaultValue: "Retry")) { executor.retryWriteConfig() }
                }
                if failure.canRollback, executor.rollbackOutcome == nil {
                    Button(AppLocalization.string("Удалить частично созданную VM…", defaultValue: "Remove the Partially Created VM…"), role: .destructive) { confirmingRollback = true }
                }
                Button(AppLocalization.string("Закрыть", defaultValue: "Close")) { onClose() }.keyboardShortcut(.defaultAction)
            }
        }
        .alert(AppLocalization.string("Удалить частично созданную VM?", defaultValue: "Remove the partially created VM?"), isPresented: $confirmingRollback) {
            Button(AppLocalization.string("Удалить", defaultValue: "Remove"), role: .destructive) { executor.rollback() }
            Button(AppLocalization.string("Отмена", defaultValue: "Cancel"), role: .cancel) {}
        } message: {
            Text(executor.rollbackDescription)
        }
    }

    static func rollbackText(_ outcome: CreateMachineRollbackOutcome) -> String {
        switch outcome {
        case .notAllowed:
            return AppLocalization.string("create.rollback.none", defaultValue: "Nothing to remove.")
        case .refused:
            return AppLocalization.string("create.rollback.refused",
                                          defaultValue: "The machine folder could not be locked, so nothing was removed. You can remove the folder manually in Finder.")
        case .done(let removed, let remaining):
            var text = removed.isEmpty
                ? AppLocalization.string("create.rollback.nothing_removed", defaultValue: "Nothing was removed.")
                : AppLocalization.format("create.rollback.removed", defaultValue: "Removed: %@.", arguments: [removed.joined(separator: ", ")])
            if !remaining.isEmpty {
                text += " " + AppLocalization.format(
                    "create.rollback.remaining",
                    defaultValue: "Remaining: %@. The app does not delete the lock file or disk image; remove the folder manually in Finder.",
                    arguments: [remaining.joined(separator: ", ")])
            }
            return text
        }
    }

    /// Success: the bundle goes to the library (once) and the machine is selected.
    private func finish(_ phase: CreateMachineExecutor.Phase) {
        guard phase == .succeeded, !opened else { return }
        opened = true
        library.open(bundle: executor.bundleURL)
    }
}
