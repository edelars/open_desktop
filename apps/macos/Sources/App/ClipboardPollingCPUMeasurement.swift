import AppKit
import Combine
import Darwin
import Foundation
import ODShared

/// Keeps a successful test measurement alive long enough for its external runner to capture the final process sample.
struct ClipboardPollingCPUGateCompletion {
    static let runnerStopTimeout: TimeInterval = 10
    private(set) var completedAt: TimeInterval?

    /// Returns true when a failed measurement should stop immediately.
    mutating func finish(success: Bool, at uptime: TimeInterval) -> Bool {
        guard success else { return true }
        guard completedAt == nil else { return false }
        completedAt = uptime
        return false
    }

    func runnerStopTimedOut(at uptime: TimeInterval) -> Bool {
        guard let completedAt else { return false }
        return uptime - completedAt >= Self.runnerStopTimeout
    }
}

/// Test-only pasteboard boundary: forwards ownership change metadata, never fetches or writes clipboard text.
final class ClipboardPollingMeasurementPasteboard: ClipboardSync.Pasteboard {
    private let source: ClipboardSync.Pasteboard
    private(set) var changeCountReads = 0
    private(set) var textReadAttempts = 0
    private(set) var textWriteAttempts = 0
    private(set) var firstChangeCount: Int?
    private(set) var lastChangeCount: Int?

    init(source: ClipboardSync.Pasteboard = ClipboardSync.NSPasteboardAdapter()) {
        self.source = source
    }

    var changeCount: Int {
        let value = source.changeCount
        changeCountReads += 1
        if firstChangeCount == nil { firstChangeCount = value }
        lastChangeCount = value
        return value
    }

    func readText() -> String? {
        textReadAttempts += 1
        return nil
    }

    func writeText(_ text: String) -> Bool {
        textWriteAttempts += 1
        return false
    }

    var changeCountChanged: Bool {
        guard let firstChangeCount, let lastChangeCount else { return false }
        return firstChangeCount != lastChangeCount
    }
}

/// A focus/state event permanently invalidates the current measurement interval, even if the condition recovers.
final class ClipboardMeasurementInvalidationLatch {
    private(set) var reason: String?
    private var observers: [NSObjectProtocol] = []
    private var stateObservation: AnyCancellable?
    private var onInvalidated: ((String) -> Void)?

    func observe(application: NSApplication, window: NSWindow,
                 state: Published<MachineRunState>.Publisher,
                 onInvalidated: @escaping (String) -> Void) {
        cancelObservers()
        self.onInvalidated = onInvalidated
        stateObservation = state.dropFirst().sink { [weak self] state in
            guard state == .running else {
                self?.invalidate("machine_state_transition_\(String(describing: state))")
                return
            }
        }
        let center = NotificationCenter.default
        observers.append(center.addObserver(
            forName: NSApplication.didResignActiveNotification, object: application, queue: .main
        ) { [weak self] _ in
            self?.invalidate("application_resigned_active")
        })
        observers.append(center.addObserver(
            forName: NSWindow.didResignKeyNotification, object: window, queue: .main
        ) { [weak self] _ in
            self?.invalidate("machine_window_resigned_key")
        })
    }

    @discardableResult
    func invalidate(_ reason: String) -> Bool {
        guard self.reason == nil else { return false }
        self.reason = reason
        onInvalidated?(reason)
        return true
    }

    func cancelObservers() {
        stateObservation?.cancel()
        stateObservation = nil
        observers.forEach(NotificationCenter.default.removeObserver)
        observers.removeAll()
        onInvalidated = nil
    }
}

/// Runs only from the signed-app, test-only desktop soak option. It creates a separate ClipboardSync fixture and does not
/// change the production MachineController instance or its config/capability gate.
final class ClipboardPollingCPUMeasurement {
    private enum Condition: String {
        case baseline
        case active
    }

    private struct CPUTime {
        let userSeconds: Double
        let systemSeconds: Double

        var totalSeconds: Double { userSeconds + systemSeconds }

        static func current() -> CPUTime? {
            var usage = rusage()
            guard getrusage(RUSAGE_SELF, &usage) == 0 else { return nil }
            return CPUTime(
                userSeconds: Double(usage.ru_utime.tv_sec) + Double(usage.ru_utime.tv_usec) / 1_000_000,
                systemSeconds: Double(usage.ru_stime.tv_sec) + Double(usage.ru_stime.tv_usec) / 1_000_000)
        }
    }

    private struct IntervalResult {
        let pair: Int
        let condition: Condition
        let wallSeconds: Double
        let userCPUSeconds: Double
        let systemCPUSeconds: Double
        let oneCorePercent: Double
        let timerCallbacks: Int
        let foregroundCallbacks: Int
        let changeCountStart: Int
        let changeCountEnd: Int
    }

    private final class ForegroundProbe {
        private let machine: MachineController
        private let windows: MachineWindowCenter
        private(set) var timerCallbacks = 0
        private(set) var activeChecks = 0
        private(set) var inactiveChecks = 0

        init(machine: MachineController, windows: MachineWindowCenter) {
            self.machine = machine
            self.windows = windows
        }

        func timerDidFire() { timerCallbacks += 1 }

        func isForegroundMachineWindow() -> Bool {
            let active = isForegroundMachineWindowNow()
            if active { activeChecks += 1 }
            else { inactiveChecks += 1 }
            return active
        }

        private func isForegroundMachineWindowNow() -> Bool {
            guard machine.hasSession, machine.runState == .running,
                  let window = windows.window(for: machine) else { return false }
            return NSApp.isActive && NSApp.keyWindow === window.display.window
        }

    }

    private static let conditions: [Condition] = [.baseline, .active, .active, .baseline, .baseline, .active]
    private static let intervalSeconds: TimeInterval = 30
    private static let settleSeconds: TimeInterval = 3

    private let machine: MachineController
    private let windows: MachineWindowCenter
    private let write: (String, [String: Any]) -> Void
    private let onFinished: (Bool) -> Void
    private var fixture: ClipboardSync?
    private var pasteboard: ClipboardPollingMeasurementPasteboard?
    private var foreground: ForegroundProbe?
    private var intervalIndex = 0
    private var phaseToken = 0
    private var sampleStartedAt: TimeInterval?
    private var cpuAtStart: CPUTime?
    private var changeCountAtStart: Int?
    private var timerCallbacksAtStart = 0
    private var activeChecksAtStart = 0
    private var adapterReadAttemptsAtStart = 0
    private var adapterWriteAttemptsAtStart = 0
    private var sendAttempts = 0
    private var sendAttemptsAtStart = 0
    private var invalidReason: String?
    private var results: [IntervalResult] = []
    private var invalidationLatch = ClipboardMeasurementInvalidationLatch()
    private var started = false
    private var finished = false

    init(machine: MachineController, windows: MachineWindowCenter,
         write: @escaping (String, [String: Any]) -> Void, onFinished: @escaping (Bool) -> Void) {
        self.machine = machine
        self.windows = windows
        self.write = write
        self.onFinished = onFinished
    }

    func start() {
        guard !started, !finished else { return }
        started = true
        startInterval()
    }

    /// Called from the soak's existing main-queue watchdog; pauses, stop, or a lost window invalidate the run.
    func monitor() {
        guard started, !finished, fixture != nil else { return }
        guard machine.hasSession, machine.runState == .running else {
            fail("machine_state_changed")
            return
        }
        guard foreground?.isForegroundMachineWindow() == true else {
            fail("foreground_machine_window_lost")
            return
        }
    }

    func cancel() {
        fail("measurement_cancelled")
    }

    private func startInterval() {
        guard intervalIndex < Self.conditions.count else {
            finishSuccessfully()
            return
        }
        guard machine.hasSession, machine.runState == .running,
              let windowController = windows.window(for: machine) else {
            fail("machine_not_running_or_key_window_not_active_at_interval_start")
            return
        }

        let condition = Self.conditions[intervalIndex]
        let pair = intervalIndex / 2 + 1
        let adapter = ClipboardPollingMeasurementPasteboard()
        let probe = ForegroundProbe(machine: machine, windows: windows)
        guard probe.isForegroundMachineWindow() else {
            fail("machine_not_running_or_key_window_not_active_at_interval_start")
            return
        }
        pasteboard = adapter
        foreground = probe
        invalidReason = nil
        invalidationLatch = ClipboardMeasurementInvalidationLatch()
        sendAttempts = 0
        installInvalidationObservers(for: windowController.display.window)

        let sync = ClipboardSync(
            pasteboard: adapter,
            enabled: { true }, // Explicit fixture only; the production controller gate is not changed.
            isActive: { [weak probe] in probe?.isForegroundMachineWindow() ?? false },
            send: { [weak self] _, completion in
                self?.sendAttempts += 1
                completion(.failure(.connectionClosed))
            },
            warn: {},
            warnAgentUnavailable: {},
            timerDidFire: { [weak probe] in probe?.timerDidFire() }
        )
        fixture = sync
        sync.machineStateChanged(.running)
        // The active phase supplies a labelled synthetic capability solely to this measurement fixture.
        sync.agentCapabilitiesChanged(enabledBits: condition == .active ? 1 : 0)

        let window = windowController.display.window
        write("clipboard_cpu_interval_settle", [
            "pair": pair,
            "condition": condition.rawValue,
            "measurement_fixture": true,
            "synthetic_clipboard_capability": condition == .active,
            "clipboard_sync_instance": "separate_test_only",
            "window_number": window.windowNumber,
            "app_is_active": NSApp.isActive,
            "key_window_is_machine": NSApp.keyWindow === window,
            "pasteboard_change_count_start": adapter.firstChangeCount as Any? ?? NSNull(),
            "app_pid": getpid(),
            "vmhost_pid": machine.processID.map { NSNumber(value: $0) } ?? NSNull(),
        ])

        phaseToken += 1
        let token = phaseToken
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.settleSeconds) { [weak self] in
            guard let self, self.phaseToken == token, !self.finished else { return }
            self.beginSample(condition: condition, pair: pair, token: token)
        }
    }

    private func beginSample(condition: Condition, pair: Int, token: Int) {
        guard fixture != nil, let pasteboard, let foreground else { return }
        monitor()
        guard invalidReason == nil, foreground.isForegroundMachineWindow(),
              machine.hasSession, machine.runState == .running else {
            fail(invalidReason ?? "foreground_or_machine_gate_failed_before_sample")
            return
        }
        guard pasteboard.textReadAttempts == 0, pasteboard.textWriteAttempts == 0, sendAttempts == 0 else {
            fail("clipboard_text_access_attempt_during_settle")
            return
        }
        guard let cpu = CPUTime.current() else {
            fail("getrusage_failed_at_interval_start")
            return
        }
        let changeCount = pasteboard.changeCount
        sampleStartedAt = ProcessInfo.processInfo.systemUptime
        cpuAtStart = cpu
        changeCountAtStart = changeCount
        timerCallbacksAtStart = foreground.timerCallbacks
        activeChecksAtStart = foreground.activeChecks
        adapterReadAttemptsAtStart = pasteboard.textReadAttempts
        adapterWriteAttemptsAtStart = pasteboard.textWriteAttempts
        sendAttemptsAtStart = sendAttempts
        write("clipboard_cpu_interval_start", [
            "pair": pair,
            "condition": condition.rawValue,
            "duration_s": Self.intervalSeconds,
            "app_user_cpu_s_start": cpu.userSeconds,
            "app_system_cpu_s_start": cpu.systemSeconds,
            "app_pid": getpid(),
            "vmhost_pid": machine.processID.map { NSNumber(value: $0) } ?? NSNull(),
            "pasteboard_change_count_start": changeCount,
            "settle_s": Self.settleSeconds,
        ])
        DispatchQueue.main.asyncAfter(deadline: .now() + Self.intervalSeconds) { [weak self] in
            guard let self, self.phaseToken == token, !self.finished else { return }
            self.endSample(condition: condition, pair: pair, token: token)
        }
    }

    private func installInvalidationObservers(for window: NSWindow) {
        invalidationLatch.cancelObservers()
        invalidationLatch.observe(application: NSApp, window: window, state: machine.$runState) { [weak self] reason in
            self?.fail(reason)
        }
    }

    private func clearInvalidationObservers() {
        invalidationLatch.cancelObservers()
    }

    private func endSample(condition: Condition, pair: Int, token: Int) {
        guard let pasteboard, let foreground,
              let sampleStartedAt, let cpuAtStart, let changeCountAtStart else { return }
        monitor()
        guard !finished else { return }
        let endUptime = ProcessInfo.processInfo.systemUptime
        guard let cpuAtEnd = CPUTime.current() else {
            fail("getrusage_failed_at_interval_end")
            return
        }
        let changeCountAtEnd = pasteboard.changeCount
        let wallSeconds = endUptime - sampleStartedAt
        let userCPUSeconds = cpuAtEnd.userSeconds - cpuAtStart.userSeconds
        let systemCPUSeconds = cpuAtEnd.systemSeconds - cpuAtStart.systemSeconds
        let totalCPUSeconds = userCPUSeconds + systemCPUSeconds
        let oneCorePercent = wallSeconds > 0 ? 100 * totalCPUSeconds / wallSeconds : 0
        let timerCallbacks = foreground.timerCallbacks - timerCallbacksAtStart
        let activeChecks = foreground.activeChecks - activeChecksAtStart
        let intervalReadAttempts = pasteboard.textReadAttempts - adapterReadAttemptsAtStart
        let intervalWriteAttempts = pasteboard.textWriteAttempts - adapterWriteAttemptsAtStart
        let intervalSendAttempts = sendAttempts - sendAttemptsAtStart

        var reasons: [String] = []
        if let invalidReason { reasons.append(invalidReason) }
        if let reason = invalidationLatch.reason { reasons.append(reason) }
        if wallSeconds < Self.intervalSeconds - 0.1 { reasons.append("short_interval") }
        if changeCountAtStart != changeCountAtEnd { reasons.append("pasteboard_change_count_changed") }
        if pasteboard.changeCountChanged { reasons.append("pasteboard_changed_during_fixture_lifetime") }
        if intervalReadAttempts != 0 { reasons.append("clipboard_text_read_attempt") }
        if intervalWriteAttempts != 0 { reasons.append("clipboard_text_write_attempt") }
        if intervalSendAttempts != 0 { reasons.append("clipboard_control_send_attempt") }
        if foreground.inactiveChecks != 0 { reasons.append("foreground_gate_failed") }
        if condition == .baseline, timerCallbacks != 0 { reasons.append("baseline_unexpected_timer_ticks") }
        if condition == .active, !(56...64).contains(timerCallbacks) { reasons.append("active_timer_tick_count_out_of_range") }

        let record: [String: Any] = [
            "pair": pair,
            "condition": condition.rawValue,
            "valid": reasons.isEmpty,
            "invalid_reasons": reasons,
            "wall_s": wallSeconds,
            "app_user_cpu_s": userCPUSeconds,
            "app_system_cpu_s": systemCPUSeconds,
            "app_total_cpu_s": totalCPUSeconds,
            "app_one_core_percent": oneCorePercent,
            "app_user_cpu_s_start": cpuAtStart.userSeconds,
            "app_system_cpu_s_start": cpuAtStart.systemSeconds,
            "app_user_cpu_s_end": cpuAtEnd.userSeconds,
            "app_system_cpu_s_end": cpuAtEnd.systemSeconds,
            "app_pid": getpid(),
            "vmhost_pid": machine.processID.map { NSNumber(value: $0) } ?? NSNull(),
            "clipboard_timer_callbacks": timerCallbacks,
            "active_window_checks": activeChecks,
            "inactive_window_checks": foreground.inactiveChecks,
            "pasteboard_change_count_start": changeCountAtStart,
            "pasteboard_change_count_end": changeCountAtEnd,
            "pasteboard_change_count_reads": pasteboard.changeCountReads,
            "text_read_attempts": intervalReadAttempts,
            "text_write_attempts": intervalWriteAttempts,
            "clipboard_send_attempts": intervalSendAttempts,
            "synthetic_clipboard_capability": condition == .active,
        ]
        write("clipboard_cpu_interval_end", record)

        clearInvalidationObservers()
        fixture?.machineStateChanged(.stopped)
        fixture = nil
        self.pasteboard = nil
        self.foreground = nil
        self.sampleStartedAt = nil
        self.cpuAtStart = nil
        self.changeCountAtStart = nil

        guard reasons.isEmpty else {
            fail("interval_\(pair)_\(condition.rawValue)_invalid")
            return
        }
        let completedChangeCountStart = changeCountAtStart
        results.append(IntervalResult(pair: pair, condition: condition, wallSeconds: wallSeconds,
                                      userCPUSeconds: userCPUSeconds, systemCPUSeconds: systemCPUSeconds,
                                      oneCorePercent: oneCorePercent, timerCallbacks: timerCallbacks,
                                      foregroundCallbacks: activeChecks,
                                      changeCountStart: completedChangeCountStart, changeCountEnd: changeCountAtEnd))
        intervalIndex += 1
        DispatchQueue.main.async { [weak self] in self?.startInterval() }
    }

    private func finishSuccessfully() {
        guard !finished else { return }
        finished = true
        let deltas = (0..<3).compactMap { pair -> Double? in
            let baseline = results.first { $0.pair == pair + 1 && $0.condition == .baseline }
            let active = results.first { $0.pair == pair + 1 && $0.condition == .active }
            guard let baseline, let active else { return nil }
            return active.oneCorePercent - baseline.oneCorePercent
        }
        let sortedDeltas = deltas.sorted()
        let median = sortedDeltas.count == 3 ? sortedDeltas[1] : Double.nan
        let appPercentValues = results.map(\.oneCorePercent).sorted()
        let validGate = results.count == Self.conditions.count && deltas.count == 3
        write("clipboard_cpu_gate_complete", [
            "valid": validGate,
            "intervals": results.count,
            "pairs": deltas.count,
            "pair_delta_one_core_percent_points": deltas,
            "median_pair_delta_one_core_percent_points": median,
            "pair_delta_min": sortedDeltas.first as Any? ?? NSNull(),
            "pair_delta_max": sortedDeltas.last as Any? ?? NSNull(),
            "app_cpu_percent_min": appPercentValues.first as Any? ?? NSNull(),
            "app_cpu_percent_max": appPercentValues.last as Any? ?? NSNull(),
            "vmhost_cpu": "sampled_separately_by_external_process_monitor",
            "clipboard_text_logged": false,
        ])
        onFinished(true)
    }

    private func fail(_ reason: String) {
        guard !finished else { return }
        finished = true
        phaseToken += 1
        clearInvalidationObservers()
        fixture?.machineStateChanged(.stopped)
        fixture = nil
        pasteboard = nil
        foreground = nil
        write("clipboard_cpu_gate_failed", [
            "reason": reason,
            "completed_intervals": results.count,
            "clipboard_text_logged": false,
        ])
        onFinished(false)
    }
}
