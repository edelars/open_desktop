import AppKit
import Foundation
import ODLocalization

// Quit of the application with machines that run (S11-11). `applicationShouldTerminate` asks when a machine runs or is paused, sends `STOP`
// to every machine that can take it, waits for the processes to end (or for the time limit), ends what is left by the policy of the client
// (SIGTERM, 500 ms, SIGKILL: `ControlClientV2.terminate`) and only then lets the application end. A quit without a live machine process
// is not delayed.
//
// The words never say "сохранить": the state of the guest is not saved (there is no suspend, STAGE_11.md 4.2). `STOP` of a running machine
// is a stop, not a save.
//
// The decision and the waiting are pure types (`QuitRules`, `QuitTeardown`) tested without a window (AppLifecycleTests.swift); `AppLifecycle`
// only puts the sheet on the screen and answers AppKit.

// MARK: decision

/// What the quit rule needs to know about one machine.
struct QuitCandidate: Equatable {
    var name: String
    var state: MachineRunState
    /// A VMHost process of this machine exists (the controller has a session).
    var hasSession: Bool
}

enum QuitDecision: Equatable {
    /// No machine process: the application ends at once.
    case terminateNow
    /// Processes exist but none runs or is paused (a start that has not finished, a process that is going away): end them without a question.
    case endProcesses
    /// At least one machine runs or is paused: ask, naming these machines.
    case confirm(names: [String])
}

enum QuitRules {
    /// Time that the machines get to answer `STOP` and exit before the client ends their processes.
    static let stopTimeout: TimeInterval = 10
    /// After `stopTimeout` the client needs SIGTERM, 500 ms and SIGKILL; this is the room for it before the application ends anyway.
    static let forceGrace: TimeInterval = 3

    /// A warning is tied to a concrete USB attachment, not just its reusable VMHost channel.
    static func writableAttachmentKey(machineID: String, attachmentID: String?) -> String? {
        attachmentID.map { "\(machineID):\($0)" }
    }

    static func unacknowledgedWritableAttachments(_ attachments: [(key: String, name: String)], warned: Set<String>) -> [(key: String, name: String)] {
        attachments.filter { !warned.contains($0.key) }
    }

    static func decision(_ machines: [QuitCandidate]) -> QuitDecision {
        let alive = machines.filter { $0.hasSession }
        guard !alive.isEmpty else { return .terminateNow }
        // A machine that is shutting down right now is not stopped silently: the question is asked, as for a running one.
        let working = alive.filter { $0.state == .running || $0.state == .paused || $0.state == .shuttingDown }
        guard !working.isEmpty else { return .endProcesses }
        return .confirm(names: working.map { $0.name })
    }

    static let stopButton = "Остановить и выйти"
    static let cancelButton = "Отмена"

    static func title(names: [String]) -> String {
        names.count == 1 ? "Остановить машину и выйти из Open Desktop?" : "Остановить машины и выйти из Open Desktop?"
    }

    /// The list of names and the consequence. No word "сохранить": the state of the guest is not saved.
    static func message(names: [String]) -> String {
        let list = names.map { "«\($0)»" }.joined(separator: ", ")
        let verb = names.count == 1 ? "Работает машина" : "Работают машины"
        return "\(verb) \(list). Перед выходом они получат команду остановки. "
            + "Состояние гостевой системы не сохраняется: несохранённые данные в ней будут потеряны."
    }

    static func localizedTitle(names: [String], language: AppLanguage = AppLocalization.currentLanguage) -> String {
        AppLocalization.string(names.count == 1 ? "quit.title.single" : "quit.title.multiple",
                               defaultValue: title(names: names), language: language)
    }

    static func localizedMessage(
        names: [String], writableUSBNames: [String] = [], language: AppLanguage = AppLocalization.currentLanguage
    ) -> String {
        let single = names.count == 1
        let base = AppLocalization.format(single ? "quit.message.single" : "quit.message.multiple",
                                          defaultValue: single
                                            ? "The machine %@ is running. It will receive a stop request before the app quits. Guest state is not saved, so unsaved data will be lost."
                                            : "These machines (%@) are running. They will receive stop requests before the app quits. Guest state is not saved, so unsaved data will be lost.",
                                          language: language, arguments: [names.joined(separator: ", ")])
        guard !writableUSBNames.isEmpty else { return base }
        let warning = AppLocalization.format(
            "quit.usb.writable",
            defaultValue: "USB storage connected with write access: %@. Pending writes may be lost when the machine stops.",
            language: language, arguments: [writableUSBNames.joined(separator: ", ")])
        return base + "\n\n" + warning
    }

    static func localizedStopButton(language: AppLanguage = AppLocalization.currentLanguage) -> String {
        AppLocalization.string("quit.stop", defaultValue: "Stop and Quit", language: language)
    }

    static func localizedCancelButton(language: AppLanguage = AppLocalization.currentLanguage) -> String {
        AppLocalization.string("quit.cancel", defaultValue: "Cancel", language: language)
    }
}

// MARK: waiting for the processes

/// A machine as the quit sees it. `MachineController` is the one implementation; the tests use a fake.
protocol QuitTarget: AnyObject {
    var hasSession: Bool { get }
    /// Sends `STOP` when the machine can take it; `false` when it cannot now (the caller ends the process instead).
    @discardableResult func stopForQuit() -> Bool
    /// SIGTERM, 500 ms, SIGKILL by the client.
    func forceTerminate()
    /// Runs the handler once, when the process has ended (at once when there is none).
    func notifyWhenProcessEnded(_ handler: @escaping () -> Void)
}

extension MachineController: QuitTarget {}

/// Stops the machines and waits. The completion runs once, with the number of processes that were still alive at the end (0 on a clean run).
final class QuitTeardown {
    typealias Schedule = (TimeInterval, @escaping () -> Void) -> Void

    private let targets: [QuitTarget]
    private let schedule: Schedule
    private let completion: (Int) -> Void
    private var remaining = 0
    private var finished = false

    /// `schedule` runs a closure after a delay on the queue where the targets live (the main queue); the tests pass their own clock.
    init(targets: [QuitTarget], schedule: @escaping Schedule, completion: @escaping (Int) -> Void) {
        self.targets = targets.filter { $0.hasSession }
        self.schedule = schedule
        self.completion = completion
    }

    func run(stopTimeout: TimeInterval = QuitRules.stopTimeout, forceGrace: TimeInterval = QuitRules.forceGrace) {
        guard !targets.isEmpty else { return finish() }
        remaining = targets.count
        for target in targets {
            target.notifyWhenProcessEnded { [self] in processEnded() }
            // A machine that cannot take `STOP` now (it has not started, a request is in flight) is ended at once: its guest state is
            // not saved either way, and the question said so.
            if !target.stopForQuit() { target.forceTerminate() }
        }
        schedule(stopTimeout) { [self] in
            guard !finished else { return }
            for target in targets where target.hasSession { target.forceTerminate() }
        }
        schedule(stopTimeout + forceGrace) { [self] in finish() }
    }

    private func processEnded() {
        remaining -= 1
        if remaining <= 0 { finish() }
    }

    private func finish() {
        guard !finished else { return }
        finished = true
        completion(targets.filter { $0.hasSession }.count)
    }
}

// MARK: application delegate

final class AppLifecycle: NSObject, NSApplicationDelegate {
    /// The machines of the library at the time of the quit. Set by the application before the first window; a delegate has no other way
    /// to reach the model (SwiftUI creates it).
    static var machines: () -> [MachineController] = { [] }
    static var reopenWelcome: () -> Void = {}
    static var lastWindowCloseUptime: TimeInterval?

    static func noteClosedFinalWindow() {
        lastWindowCloseUptime = ProcessInfo.processInfo.systemUptime
    }

    private var quitInProgress = false
    private var teardown: QuitTeardown?

    /// Closing the last window leaves the app running; reopening it from the Dock restores welcome.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag,
           Self.lastWindowCloseUptime.map({ ProcessInfo.processInfo.systemUptime - $0 > 0.5 }) ?? true {
            Self.reopenWelcome()
        }
        return false
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        // A second quit while the sheet is open or the machines are stopping waits for the first one.
        if quitInProgress { return .terminateLater }
        let machines = Self.machines()
        let candidates = machines.map { QuitCandidate(name: $0.displayName, state: $0.runState, hasSession: $0.hasSession) }
        switch QuitRules.decision(candidates) {
        case .terminateNow:
            return .terminateNow
        case .endProcesses:
            quitInProgress = true
            stopAndQuit(machines)
            return .terminateLater
        case .confirm(let names):
            quitInProgress = true
            let targets = machines.filter {
                $0.hasSession && ($0.runState == .running || $0.runState == .paused || $0.runState == .shuttingDown)
            }
            func writableAttachments() -> [(key: String, name: String)] {
                targets.compactMap { machine in
                    guard let channel = machine.usbStorage, channel.writable,
                          let key = QuitRules.writableAttachmentKey(machineID: machine.id, attachmentID: channel.attachmentIdentity) else { return nil }
                    return (key, channel.deviceName ?? AppLocalization.string("usb.menu", defaultValue: "USB storage"))
                }
            }
            func confirmAndStop() {
                let displayedAttachments = writableAttachments()
                let displayedKeys = Set(displayedAttachments.map(\.key))
                let displayedNames = displayedAttachments.map(\.name)
                ask(names: names, writableUSBNames: displayedNames) { [self] confirmed in
                    guard confirmed else {
                        quitInProgress = false
                        sender.reply(toApplicationShouldTerminate: false)
                        return
                    }
                    let freshWritable = QuitRules.unacknowledgedWritableAttachments(writableAttachments(), warned: displayedKeys)
                    guard !freshWritable.isEmpty else { stopAndQuit(machines); return }
                    confirmAndStop()
                }
            }
            confirmAndStop()
            return .terminateLater
        }
    }

    private func stopAndQuit(_ machines: [MachineController]) {
        let teardown = QuitTeardown(
            targets: machines,
            schedule: { delay, work in DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work) },
            completion: { leftAlive in
                if leftAlive > 0 {
                    FileHandle.standardError.write(Data("OpenDesktop: при выходе остались процессы машин: \(leftAlive)\n".utf8))
                }
                NSApp.reply(toApplicationShouldTerminate: true)
            })
        self.teardown = teardown
        teardown.run()
    }

    private func ask(names: [String], writableUSBNames: [String], answer: @escaping (Bool) -> Void) {
        let alert = NSAlert()
        alert.messageText = QuitRules.localizedTitle(names: names)
        alert.informativeText = QuitRules.localizedMessage(names: names, writableUSBNames: writableUSBNames)
        alert.alertStyle = .warning
        alert.addButton(withTitle: QuitRules.localizedStopButton())
        alert.addButton(withTitle: QuitRules.localizedCancelButton())
        if let window = NSApp.keyWindow ?? NSApp.mainWindow ?? NSApp.windows.first(where: { $0.isVisible }) {
            alert.beginSheetModal(for: window) { response in answer(response == .alertFirstButtonReturn) }
        } else {
            answer(alert.runModal() == .alertFirstButtonReturn)
        }
    }
}
