import AppKit
import Foundation
import ODShared

/// Owns opt-in text clipboard polling for one machine. Clipboard payloads and generations never go to logs.
final class ClipboardSync {
    typealias Send = (ControlV2Clipboard, @escaping (Result<ControlV2Reply, ControlClientError>) -> Void) -> Void

    private struct PendingValue {
        let clipboard: ControlV2Clipboard
        var epoch: UInt64
    }

    private struct InFlightValue {
        let token: UInt64
        let clipboard: ControlV2Clipboard
        let epoch: UInt64
    }

    protocol Pasteboard {
        var changeCount: Int { get }
        func readText() -> String?
        func writeText(_ text: String) -> Bool
    }

    final class NSPasteboardAdapter: Pasteboard {
        private let pasteboard: NSPasteboard
        init(_ pasteboard: NSPasteboard = .general) { self.pasteboard = pasteboard }
        var changeCount: Int { pasteboard.changeCount }
        func readText() -> String? {
            guard pasteboard.availableType(from: [.string]) != nil else { return nil }
            return pasteboard.string(forType: .string)
        }
        func writeText(_ text: String) -> Bool {
            pasteboard.clearContents()
            return pasteboard.setString(text, forType: .string)
        }
    }

    private let enabled: () -> Bool
    private let isActive: () -> Bool
    private let send: Send
    private let pasteboard: Pasteboard
    private let warn: () -> Void
    private let warnAgentUnavailable: () -> Void
    private let timerDidFire: () -> Void
    private var timer: Timer?
    private var currentState: MachineRunState = .stopped
    private var running = false
    private var lastChangeCount: Int
    private var nextGeneration: UInt32 = 1
    private var warnedOversize = false
    private var warnedAgentUnavailable = false
    private var agentCapabilitiesKnown = false
    private var agentClipboardEnabled = false
    private var sessionEpoch: UInt64 = 0
    private var nextSendToken: UInt64 = 1
    private var pendingValue: PendingValue?
    private var inFlightValue: InFlightValue?
    private var retryOnNextPoll = false
    private var suppressEcho: ControlV2Clipboard?

    init(
        pasteboard: Pasteboard = NSPasteboardAdapter(),
        enabled: @escaping () -> Bool,
        isActive: @escaping () -> Bool,
        send: @escaping Send,
        warn: @escaping () -> Void,
        warnAgentUnavailable: @escaping () -> Void = {},
        timerDidFire: @escaping () -> Void = {}
    ) {
        self.pasteboard = pasteboard
        self.enabled = enabled
        self.isActive = isActive
        self.send = send
        self.warn = warn
        self.warnAgentUnavailable = warnAgentUnavailable
        self.timerDidFire = timerDidFire
        lastChangeCount = pasteboard.changeCount
    }

    deinit { timer?.invalidate() }

    func machineStateChanged(_ state: MachineRunState) {
        currentState = state
        if state == .starting || state == .stopped || state == .failed {
            sessionEpoch &+= 1
            agentCapabilitiesKnown = false
            agentClipboardEnabled = false
            warnedAgentUnavailable = false
            pendingValue = nil
            inFlightValue = nil
            retryOnNextPoll = false
            suppressEcho = nil
        }
        running = state == .running
        guard running, enabled(), agentCapabilitiesKnown, agentClipboardEnabled else {
            timer?.invalidate()
            timer = nil
            showAgentUnavailableIfNeeded()
            return
        }
        guard timer == nil else { return }
        lastChangeCount = pasteboard.changeCount
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in
            guard let self else { return }
            self.timerDidFire()
            self.pollOnce()
        }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
        retryOnNextPoll = false
        sendPendingIfPossible()
    }

    func agentCapabilitiesChanged(enabledBits: UInt32) {
        sessionEpoch &+= 1
        agentCapabilitiesKnown = true
        agentClipboardEnabled = enabledBits & 1 != 0
        if !agentClipboardEnabled {
            pendingValue = nil
            retryOnNextPoll = false
            suppressEcho = nil
        } else if var pendingValue {
            pendingValue.epoch = sessionEpoch
            self.pendingValue = pendingValue
        }
        machineStateChanged(currentState)
    }

    /// Applies a validated guest event only when this opted-in machine is the active machine window.
    func receive(_ value: ControlV2Clipboard) {
        guard running, enabled(), agentCapabilitiesKnown, agentClipboardEnabled, isActive(), value.validate() == nil else { return }
        let text = String(decoding: value.text, as: UTF8.self)
        guard pasteboard.writeText(text) else { return }
        pendingValue = nil
        suppressEcho = value
        lastChangeCount = pasteboard.changeCount
    }

    /// Exposed internally for deterministic tests; the app calls this from a 500 ms main-runloop timer.
    func pollOnce() {
        guard running, enabled(), agentCapabilitiesKnown, agentClipboardEnabled, isActive() else { return }
        retryOnNextPoll = false
        let count = pasteboard.changeCount
        if count != lastChangeCount {
            lastChangeCount = count
            pendingValue = nil // a newer pasteboard value supersedes any delayed retry
            guard let text = pasteboard.readText() else {
                suppressEcho = nil
                sendPendingIfPossible()
                return
            }
            let bytes = Array(text.utf8)
            if let suppressEcho {
                self.suppressEcho = nil
                if suppressEcho.text == bytes {
                    sendPendingIfPossible()
                    return
                }
            }
            guard !bytes.contains(0) else {
                sendPendingIfPossible()
                return
            }
            guard bytes.count <= ControlV2Clipboard.maxTextBytes else {
                if !warnedOversize {
                    warnedOversize = true
                    warn()
                }
                sendPendingIfPossible()
                return
            }
            let value = ControlV2Clipboard(generation: nextGeneration, text: bytes)
            nextGeneration = nextGeneration == UInt32.max ? 1 : nextGeneration + 1
            pendingValue = PendingValue(clipboard: value, epoch: sessionEpoch)
        }
        sendPendingIfPossible()
    }

    private func sendPendingIfPossible() {
        guard running, enabled(), agentCapabilitiesKnown, agentClipboardEnabled, isActive(),
              !retryOnNextPoll, inFlightValue == nil, let pending = pendingValue else { return }
        let token = nextSendToken
        nextSendToken = nextSendToken == UInt64.max ? 1 : nextSendToken + 1
        let request = InFlightValue(token: token, clipboard: pending.clipboard, epoch: sessionEpoch)
        inFlightValue = request
        send(pending.clipboard) { [weak self] result in
            guard let self, self.inFlightValue?.token == token else { return }
            self.inFlightValue = nil
            guard request.epoch == self.sessionEpoch else {
                self.sendPendingIfPossible()
                return
            }
            switch result {
            case .success:
                if self.pendingValue?.clipboard == request.clipboard && self.pendingValue?.epoch == request.epoch {
                    self.pendingValue = nil
                }
                self.sendPendingIfPossible()
            case .failure(.refused(let report, _)) where report.code == ControlV2ErrorCode.unsupportedNoAgent.rawValue:
                self.agentCapabilitiesChanged(enabledBits: 0)
            case .failure(.requestInFlight), .failure(.notReady):
                self.retryOnNextPoll = true
            case .failure(.refused(let report, _)) where Self.isTransient(report.code):
                self.retryOnNextPoll = true
            case .failure:
                if self.pendingValue?.clipboard == request.clipboard { self.pendingValue = nil }
            }
        }
    }

    private static func isTransient(_ code: UInt32) -> Bool {
        code == ControlV2ErrorCode.busy.rawValue || code == ControlV2ErrorCode.invalidState.rawValue ||
            code == ControlV2ErrorCode.operationInProgress.rawValue
    }

    private func showAgentUnavailableIfNeeded() {
        guard running, enabled(), agentCapabilitiesKnown, !agentClipboardEnabled, !warnedAgentUnavailable else { return }
        warnedAgentUnavailable = true
        warnAgentUnavailable()
    }
}
