import AppKit
import Foundation
import ODDisplay
import ODShared

/// Opt-in S11-61 driver inside the product executable. Ordinary launches never construct this type.
final class DesktopSoakTestMode {
    private static var active: DesktopSoakTestMode?
    private let machine: MachineController
    private let host: HostConditions
    private let windows: MachineWindowCenter
    private let restoreAvailableSpace: (URL) -> UInt64?
    private let logURL: URL
    private let scoredSeconds: TimeInterval
    private let clipboardPollCPUGate: Bool
    private let warmupSeconds: TimeInterval = 5 * 60
    private let startedAt = ProcessInfo.processInfo.systemUptime
    private var acceptedFrames = 0
    private var frameEvidenceWritten = false
    private var readyAt: TimeInterval?
    private var stopping = false
    private var lastStopAttempt: TimeInterval = -.infinity
    private var failedStopReported = false
    private var lowSpaceDeadline: TimeInterval?
    private var lowSpaceResumePending = false
    private var lowSpaceResumeDeadline: TimeInterval?
    private var nextLowSpaceResumeAttempt: TimeInterval = 0
    private var activationPolicyRequested = false
    private var lastActivationSnapshot: String?
    private var preReadyFailureReported = false
    private var lastNoticeKey: String?
    private var lastState: MachineRunState = .stopped
    private var poll: DispatchSourceTimer?
    private var clipboardCPUMeasurement: ClipboardPollingCPUMeasurement?
    private var clipboardCPUGateCompletion = ClipboardPollingCPUGateCompletion()

    private init(machine: MachineController, host: HostConditions, windows: MachineWindowCenter,
                 logURL: URL, scoredMinutes: Double, clipboardPollCPUGate: Bool) {
        self.machine = machine
        self.host = host
        self.windows = windows
        restoreAvailableSpace = machine.availableSpace
        self.logURL = logURL
        scoredSeconds = scoredMinutes * 60
        self.clipboardPollCPUGate = clipboardPollCPUGate
    }

    static func start(machine: MachineController, host: HostConditions, windows: MachineWindowCenter,
                      logURL: URL, scoredMinutes: Double, clipboardPollCPUGate: Bool = false) {
        let mode = DesktopSoakTestMode(machine: machine, host: host, windows: windows,
                                       logURL: logURL, scoredMinutes: scoredMinutes,
                                       clipboardPollCPUGate: clipboardPollCPUGate)
        active = mode
        do {
            try FileManager.default.createDirectory(at: logURL.deletingLastPathComponent(), withIntermediateDirectories: true)
            FileManager.default.createFile(atPath: logURL.path, contents: nil)
        }
        catch {
            FileHandle.standardError.write(Data("OpenDesktop: desktop soak log: \(error)\n".utf8))
            exit(2)
        }
        windows.acceptedFrameObserverForTesting = { [weak mode] _, _, _, _, count, _ in
            guard let mode else { return }
            mode.acceptedFrames = max(mode.acceptedFrames, count)
            if !mode.frameEvidenceWritten {
                mode.frameEvidenceWritten = true
                mode.write("frame_accepted", ["accepted_frame_count": mode.acceptedFrames])
            }
        }
        mode.write("launch", ["scored_minutes": scoredMinutes, "warmup_seconds": mode.warmupSeconds])
        machine.start()
        mode.startPolling()
    }

    private func startPolling() {
        let timer = DispatchSource.makeTimerSource(queue: .main)
        timer.schedule(deadline: .now() + 0.25, repeating: 0.25)
        timer.setEventHandler { [weak self] in self?.tick() }
        timer.activate()
        poll = timer
    }

    private func tick() {
        let application = NSApplication.shared
        let elapsed = ProcessInfo.processInfo.systemUptime - startedAt
        if machine.runState != lastState {
            let previous = lastState
            lastState = machine.runState
            write("state_changed", ["from": String(describing: previous), "to": String(describing: lastState),
                                    "pause_reason": machine.pauseReason.map { String(describing: $0) } ?? "none"])
        }
        if let notice = machine.notice {
            let key = notice.text + "\n" + (notice.details ?? "")
            if key != lastNoticeKey {
                lastNoticeKey = key
                write("machine_notice", ["text": notice.text, "details": notice.details ?? "",
                                          "explains_exit": notice.explainsExit])
            }
        } else {
            lastNoticeKey = nil
        }
        if FileManager.default.fileExists(atPath: logURL.appendingPathExtension("stop").path) {
            clipboardCPUMeasurement?.cancel()
            stopMachine()
        }
        if stopping { clipboardCPUMeasurement?.cancel(); stopMachine() }
        if !stopping, clipboardCPUGateCompletion.runnerStopTimedOut(at: elapsed) {
            write("clipboard_cpu_gate_runner_stop_timeout", [
                "wait_seconds": ClipboardPollingCPUGateCompletion.runnerStopTimeout,
            ])
            stopMachine()
        }
        processLowSpace()
        guard let readyAt else {
            if machine.runState == .running, acceptedFrames > 0, let window = windows.window(for: machine) {
                let nativeWindow = window.display.window
                if !activationPolicyRequested {
                    let policySet = application.setActivationPolicy(.regular)
                    activationPolicyRequested = true
                    write("activation_policy", ["set_succeeded": policySet,
                                                 "activation_policy_raw": application.activationPolicy().rawValue])
                }
                let runningApplicationActivated = NSRunningApplication.current.activate(
                    options: [.activateAllWindows])
                application.activate(ignoringOtherApps: true)
                nativeWindow.makeKeyAndOrderFront(nil)
                let keyWindow = application.keyWindow
                let snapshot = [application.activationPolicy().rawValue.description,
                                String(application.isActive),
                                String(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1),
                                String(nativeWindow.windowNumber), String(nativeWindow.canBecomeKey),
                                String(nativeWindow.isVisible), String(nativeWindow.isOnActiveSpace),
                                String(keyWindow?.windowNumber ?? -1), String(application.windows.count),
                                String(runningApplicationActivated)].joined(separator: ":")
                if snapshot != lastActivationSnapshot {
                    lastActivationSnapshot = snapshot
                    write("activation_snapshot", ["activation_policy_raw": application.activationPolicy().rawValue,
                        "app_is_active": application.isActive,
                        "running_application_activate_succeeded": runningApplicationActivated,
                        "frontmost_pid": NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1,
                        "machine_window_number": nativeWindow.windowNumber,
                        "machine_window_can_be_key": nativeWindow.canBecomeKey,
                        "machine_window_visible": nativeWindow.isVisible,
                        "machine_window_on_active_space": nativeWindow.isOnActiveSpace,
                        "key_window_number": keyWindow?.windowNumber ?? -1,
                        "key_window_is_machine": keyWindow === nativeWindow,
                        "app_window_count": application.windows.count])
                }
                if application.isActive && keyWindow === nativeWindow {
                    self.readyAt = elapsed
                    write("ready", ["score_clock_started": !clipboardPollCPUGate,
                                     "window_visible": window.display.window.isVisible,
                                     "clipboard_poll_cpu_gate": clipboardPollCPUGate])
                    if clipboardPollCPUGate {
                        let measurement = ClipboardPollingCPUMeasurement(
                            machine: machine, windows: windows,
                            write: { [weak self] event, fields in self?.write(event, fields) },
                            onFinished: { [weak self] succeeded in
                                guard let self else { return }
                                let completionTime = ProcessInfo.processInfo.systemUptime - self.startedAt
                                if self.clipboardCPUGateCompletion.finish(success: succeeded, at: completionTime) {
                                    self.stopMachine()
                                }
                            })
                        clipboardCPUMeasurement = measurement
                        measurement.start()
                    } else {
                        scheduleHostEvents()
                        DispatchQueue.main.asyncAfter(deadline: .now() + warmupSeconds + scoredSeconds + 30) { [weak self] in
                            self?.stopMachine()
                        }
                    }
                }
            }
            if elapsed > 120, !preReadyFailureReported {
                preReadyFailureReported = true
                write("failed", ["reason": "machine did not reach running with an accepted frame within 120 seconds"])
                stopMachine()
                self.readyAt = elapsed
            }
            return
        }
        if stopping, !machine.hasSession {
            let normalExit: Bool
            if let exit = machine.lastExit, case .exited(0) = exit.termination {
                normalExit = true
            } else {
                normalExit = false
            }
            write("stopped", ["graceful": normalExit,
                              "termination": machine.lastExit.map { String(describing: $0.termination) } ?? "missing"])
            stopPolling()
            NSApp.terminate(nil)
            return
        }
        clipboardCPUMeasurement?.monitor()
        if stopping, elapsed - readyAt > warmupSeconds + scoredSeconds + 60, !failedStopReported {
            failedStopReported = true
            write("failed", ["reason": "STOP did not reap the app-owned VMHost within 30 seconds"])
            machine.forceTerminate()
        }
    }

    private func scheduleHostEvents() {
        let period: TimeInterval = scoredSeconds <= 120 ? 5 : 300
        let schedule: [(TimeInterval, HostEventKind)] = scoredSeconds <= 120
            ? [(5, .sleep), (10, .wake), (15, .screens), (20, .memory), (25, .lowSpace)]
            : [(300, .sleep), (360, .wake), (420, .screens), (480, .memory), (540, .lowSpace)]
        let rounds = scoredSeconds <= 120 ? 1 : Int(ceil(scoredSeconds / period))
        for round in 0..<rounds {
            for (offset, kind) in schedule {
                let delay = warmupSeconds + Double(round) * period + offset - period
                guard delay < warmupSeconds + scoredSeconds else { continue }
                DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                    guard let self, !self.stopping else { return }
                    self.host.simulate(kind)
                    if kind == .lowSpace { self.lowSpaceDeadline = ProcessInfo.processInfo.systemUptime + 20 }
                    self.write("host_event", ["kind": kind.rawValue])
                }
            }
        }
    }

    private func processLowSpace() {
        let now = ProcessInfo.processInfo.systemUptime
        if let deadline = lowSpaceDeadline {
            if machine.runState == .paused, machine.pauseReason == .diskSpace {
                lowSpaceDeadline = nil
                write("low_space_pause_observed", ["pause_reason": "diskSpace"])
                machine.availableSpace = restoreAvailableSpace
                write("low_space_restored", ["available_space_source": "original bundle-volume reader"])
                lowSpaceResumePending = true
                lowSpaceResumeDeadline = now + 20
                nextLowSpaceResumeAttempt = now
            } else if now >= deadline {
                lowSpaceDeadline = nil
                machine.availableSpace = restoreAvailableSpace
                write("failed", ["reason": "low-space simulation did not reach paused/diskSpace within 20 seconds"])
            }
        }
        if lowSpaceResumePending {
            if machine.runState == .running {
                lowSpaceResumePending = false
                lowSpaceResumeDeadline = nil
                write("low_space_resume_observed", ["explicit_resume": true])
            } else if let deadline = lowSpaceResumeDeadline, now >= deadline {
                lowSpaceResumePending = false
                lowSpaceResumeDeadline = nil
                write("failed", ["reason": "restored low-space machine did not resume within 20 seconds"])
            } else if machine.runState == .paused, machine.allows(.resume), now >= nextLowSpaceResumeAttempt {
                machine.resume(reason: .user)
                nextLowSpaceResumeAttempt = now + 1
            }
        }
    }

    private func stopMachine() {
        if !stopping {
            stopping = true
            write("stop_requested", [:])
        }
        let elapsed = ProcessInfo.processInfo.systemUptime - startedAt
        guard machine.hasSession, elapsed - lastStopAttempt >= 1, machine.allows(.stop) else { return }
        lastStopAttempt = elapsed
        machine.stop()
    }

    private func stopPolling() {
        poll?.cancel()
        poll = nil
        windows.acceptedFrameObserverForTesting = nil
        Self.active = nil
    }

    private func write(_ event: String, _ fields: [String: Any]) {
        let elapsed = ProcessInfo.processInfo.systemUptime - startedAt
        let window = windows.window(for: machine)
        let pid: Any = machine.processID.map { NSNumber(value: $0) } ?? NSNull()
        var record: [String: Any] = [
            "elapsed_s": elapsed,
            "event": event,
            "state": String(describing: machine.runState),
            "pause_reason": machine.pauseReason.map { String(describing: $0) } ?? "none",
            "pid": pid,
            "has_session": machine.hasSession,
            "frame_count": acceptedFrames,
            "app_is_active": NSApp?.isActive ?? false,
            "key_window_is_machine": window.map { NSApp?.keyWindow === $0.display.window } ?? false,
            "window_visible": window?.display.window.isVisible ?? false,
            "window_is_key": window?.display.window.isKeyWindow ?? false,
            "window_is_active": window.map { windows.active === $0 } ?? false,
            "frame_state": window.map { String(describing: $0.frameState) } ?? "no_window",
        ]
        if let window {
            let frame = window.display.window.frame
            record["window_frame"] = ["x": frame.origin.x, "y": frame.origin.y,
                                      "width": frame.width, "height": frame.height]
        }
        fields.forEach { record[$0.key] = $0.value }
        do {
            let data = try JSONSerialization.data(withJSONObject: record, options: [.sortedKeys, .fragmentsAllowed]) + Data([0x0a])
            let file = try FileHandle(forWritingTo: logURL)
            try file.seekToEnd()
            try file.write(contentsOf: data)
            try file.close()
        } catch {
            FileHandle.standardError.write(Data("OpenDesktop: desktop soak log write: \(error)\n".utf8))
        }
    }
}
