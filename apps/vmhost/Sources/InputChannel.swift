import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif

// VMHost end of the input channel (protocols/control/INPUT_TRANSPORT_V1.md, task S10-16).
//
// Enabled ONLY by `--input-fd N`; the test-only `--display-smoke` path keeps its queue trace consumer, while ControlV2 profile 16
// can drain v2 records into its same firmware owner. Without it there is no input channel and the normal path is unchanged. The
// channel reads ODIT messages from the inherited socketpair end, checks every header before
// its payload, runs the bounded queue of section 7 (InputQueue.swift, shared with the UI), answers HELLO with ACCEPT and
// reports counters with STATUS (at most every 100 ms).
//
// Normal display/control modes retain the existing test-only trace consumer. A separate headless owner smoke can drain v2
// records into the public input C ABI; it uses that ABI's own firmware owner for run and display epoch and does not use a
// display session or claim guest HID delivery.
//
// An error on this channel (EOF, socket error, protocol error) closes only this channel (section 8.3): FOCUS LOST is queued if the
// state was FOCUSED, the descriptor is closed, frame transport goes on.

enum InputChannelHostError: Error, CustomStringConvertible {
    case setup(String)

    var description: String {
        switch self {
        case let .setup(what): return "input channel: \(what)"
        }
    }
}

final class InputHostChannel {
    enum Phase: Equatable {
        case waitHello
        case running
        case closed(String)
    }

    /// Section 7.5: STATUS at most every 100 ms, the last change not later than 100 ms after it.
    static let statusIntervalNs: UInt64 = 100_000_000
    /// Bound of the work for one `service` call: messages are read in pieces of one largest message.
    private static let maxReadsPerService = 64

    /// Section 4.2 `GUEST_DELIVERY` of an ACCEPT sent at once: the board has no input device, so this is false. Profile 128 has one
    /// (INSTALL_MESSAGES.md 7); its ACCEPT is deferred until CONFIGURE (`defersAcceptUntilConfigured`) and carries the flag then.
    static let guestDelivery = false

    /// Set by the VMHost mode that has the helper of profile 128: the first HELLO is read, but ACCEPT waits until the profile is known
    /// (`releaseAccept`). Nothing else may arrive from the UI before ACCEPT (INPUT_TRANSPORT_V2 8.1); a message that does is a protocol error.
    var defersAcceptUntilConfigured = false
    private(set) var isAcceptPending = false

    private(set) var fd: Int32
    private let protocolVersion: UInt16
    private(set) var phase = Phase.waitHello
    private(set) var queue = InputQueue()
    private var decoder = InputDecoder(direction: .uiToHost, requiredFirstKind: .hello)
    private var decoderV2 = InputTransportV2.Decoder(direction: .uiToHost, requiredFirstKind: .hello)
    private var partial: [UInt8] = []
    private var pendingStatus: [UInt8]?
    private var reportedCounters: (UInt64, UInt64, UInt64) = (0, 0, 0)
    private var lastStatusNs: UInt64?
    private let trace: Bool
    private let rejectPanRecordsBeforeQueueMerge: Bool
    private var protocolErrors = 0
    private var lastCurrentV2PointerEpoch: UInt64?
    private(set) var staleV2AbsoluteRecords: UInt64 = 0
    private(set) var rejectedV2PanRecords: UInt64 = 0

    init(fd: Int32, trace: Bool = false, protocolVersion: UInt16 = 1,
         rejectPanRecordsBeforeQueueMerge: Bool = false) throws {
        self.fd = fd
        self.trace = trace
        guard protocolVersion == 1 || protocolVersion == 2 else {
            throw InputChannelHostError.setup("unsupported input version \(protocolVersion)")
        }
        self.protocolVersion = protocolVersion
        self.rejectPanRecordsBeforeQueueMerge = rejectPanRecordsBeforeQueueMerge
        // Section 2.2 item 3: other children of VMHost must not inherit the channel; non-blocking mode on this end.
        guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else { throw InputChannelHostError.setup("FD_CLOEXEC errno \(errno)") }
        guard InputSocket.makeNonBlocking(fd) else { throw InputChannelHostError.setup("O_NONBLOCK errno \(errno)") }
        guard InputSocket.setNoSigpipe(fd) else { throw InputChannelHostError.setup("SO_NOSIGPIPE errno \(errno)") }
    }

    deinit { if fd >= 0 { Darwin.close(fd) } }

    var isOpen: Bool {
        if case .closed = phase { return false }
        return true
    }

    var closeReason: String? {
        if case let .closed(reason) = phase { return reason }
        return nil
    }

    /// Events to poll on the socket: always readable; writable while an output message waits.
    var pollEvents: Int16 {
        guard isOpen else { return 0 }
        return Int16(POLLIN) | (partial.isEmpty && pendingStatus == nil ? 0 : Int16(POLLOUT))
    }

    var status: InputStatus {
        InputStatus(
            rejectedDowns: queue.rejectedDowns, mergedMotions: queue.mergedMotions,
            droppedUnfocused: queue.droppedUnfocused, queueDepth: UInt32(queue.count))
    }

    /// Milliseconds until the channel needs attention for a STATUS that is due, or nil when nothing is due.
    func pollTimeoutMs(nowNs: UInt64) -> Int32? {
        guard isOpen, countersChanged else { return nil }
        guard let last = lastStatusNs, nowNs < last + InputHostChannel.statusIntervalNs else { return 0 }
        return Int32((last + InputHostChannel.statusIntervalNs - nowNs + 999_999) / 1_000_000)
    }

    private var countersChanged: Bool {
        let now = (queue.rejectedDowns, queue.mergedMotions, queue.droppedUnfocused)
        return now != reportedCounters
    }

    // MARK: Service

    /// One step: read what is there, run the queue rules, send what the socket takes, report counters and (test-only) trace.
    /// `mode` is the current display mode (nil without an active display); it is read lazily per message.
    func service(revents: Int16, nowNs: UInt64, mode: () -> InputDisplayMode?) {
        if isOpen {
            if revents & Int16(POLLNVAL) != 0 {
                closeChannel(reason: "poll reported an invalid descriptor")
            } else {
                if revents & Int16(POLLOUT) != 0 { flushOutput() }
                if isOpen, revents & Int16(POLLIN | POLLHUP | POLLERR) != 0 { readAvailable(mode: mode) }
            }
        }
        reportStatusIfDue(nowNs: nowNs)
        if isOpen { flushOutput() }
        if trace { drainTrace(mode: mode()) }
    }

    enum OwnerDisposition { case accepted, discard, retry, fatal(UInt32) }

    /// Drains only after the caller has submitted the current head. QUEUE_FULL preserves the exact head for a later retry.
    func drainToOwner(enabled: Bool = true, mode: () -> InputDisplayMode?,
                      submit: (InputRecord, InputDisplayMode?) -> OwnerDisposition,
                      serviceOwner: () -> Bool, pauseWhen: () -> Bool = { false }) {
        guard enabled else { return }
        while let head = queue.records.first {
            guard !pauseWhen() else { return }
            switch submit(head, mode()) {
            case .accepted, .discard:
                _ = queue.pop()
                if pauseWhen() { return }
            case .fatal(let status):
                closeChannel(reason: "input owner ABI status \(status)")
                return
            case .retry:
                // Bounded retries per service call. The queue head remains intact if the owner did not become available.
                var attempts = 0
                while attempts < 8 {
                    attempts += 1
                    guard serviceOwner() else { return }
                    guard !pauseWhen() else { return }
                    switch submit(head, mode()) {
                    case .accepted, .discard:
                        _ = queue.pop()
                        if pauseWhen() { return }
                        break
                    case .fatal(let status): closeChannel(reason: "input owner ABI status \(status)"); return
                    case .retry: continue
                    }
                    break
                }
                if attempts == 8 { return }
            }
        }
    }

    private func readAvailable(mode: () -> InputDisplayMode?) {
        var buffer = [UInt8](repeating: 0, count: protocolVersion == 2 ? 48 : InputProtocol.maxMessageToHost)
        var reads = 0
        while isOpen, reads < InputHostChannel.maxReadsPerService {
            reads += 1
            switch InputSocket.receive(fd: fd, into: &buffer, maxBytes: buffer.count) {
            case let .data(count):
                do {
                    let bytes = Array(buffer[0..<count])
                    let messages: [InputMessage]
                    if protocolVersion == 2 {
                        messages = try decoderV2.append(bytes).map { $0.queueAdapterMessage() }
                    } else {
                        messages = try decoder.append(bytes)
                    }
                    for message in messages {
                        try handle(message, mode: mode)
                        if !isOpen { return }
                    }
                } catch InputProtocolError.incompatibleVersion(let version) {
                    // Section 9.1: one VERSION with our version, then close.
                    protocolErrors += 1
                    sendVersionReply()
                    closeChannel(reason: "peer protocol version \(version)")
                    return
                } catch InputTransportV2.HeaderError.incompatibleVersion(let version) {
                    protocolErrors += 1
                    sendVersionReply()
                    closeChannel(reason: "peer protocol version \(version)")
                    return
                } catch InputProtocolError.badMagic {
                    protocolErrors += 1
                    closeChannel(reason: "foreign magic")
                    return
                } catch {
                    protocolErrors += 1
                    closeChannel(reason: "\(error)")
                    return
                }
            case .wouldBlock:
                return
            case .eof:
                closeChannel(reason: "EOF")
                return
            case let .error(code):
                closeChannel(reason: "socket error \(code)")
                return
            case .ancillary:
                protocolErrors += 1
                closeChannel(reason: "protocol error: descriptor or control data in a message")
                return
            }
        }
    }

    private func handle(_ message: InputMessage, mode: () -> InputDisplayMode?) throws {
        switch phase {
        case .waitHello:
            // Section 8.2 item 1: the first message must be HELLO; ACCEPT goes out at once, then UNFOCUSED.
            guard !isAcceptPending else { throw InputProtocolError.malformed("message \(message.kind) before ACCEPT") }
            guard case .hello = message else { throw InputProtocolError.malformed("first message is \(message.kind), not HELLO") }
            if defersAcceptUntilConfigured {
                isAcceptPending = true
                return
            }
            partial = encode(.accept(flags: InputHostChannel.guestDelivery ? InputProtocol.acceptGuestDeliveryFlag : 0))
            phase = .running
            flushOutput()
        case .running:
            switch message {
            case .hello:
                throw InputProtocolError.malformed("second HELLO")
            case let .focus(gained):
                if !gained { lastCurrentV2PointerEpoch = nil }
                try expect(queue.focus(gained: gained))
            case let .usage(usage):
                if protocolVersion == 2, usage.page == InputUsagePage.button, !(1...3).contains(usage.id) {
                    throw InputProtocolError.malformed("v2 supports pointer buttons 1 through 3")
                }
                if protocolVersion == 2, usage.page == InputUsagePage.button, usage.down {
                    guard let currentMode = mode(),
                          let pointerEpoch = lastCurrentV2PointerEpoch,
                          pointerEpoch == currentMode.modeChangeCount else {
                        throw InputProtocolError.malformed("button DOWN without current v2 absolute position")
                    }
                }
                try expect(queue.usage(page: usage.page, id: usage.id, down: usage.down))
                if protocolVersion == 2, usage.page == InputUsagePage.button, usage.down {
                    lastCurrentV2PointerEpoch = nil
                }
            case let .motion(motion):
                // Section 8.2 item 4, on receipt: a stale absolute part is reset (not an error); the same count with another
                // size is an error; a record that has nothing left is dropped. In UNFOCUSED the queue reports the error.
                guard queue.state != .unfocused else { throw InputProtocolError.malformed("MOTION while unfocused") }
                // GAINED_PENDING (7.4): every MOTION is dropped and counted in `dropped_unfocused`, also one that the
                // reconciliation would drop as empty. In FOCUSED a MOTION dropped as empty is counted nowhere: it is not
                // merged (`merged_motions`, section 4.2) and not a refusal.
                if queue.state == .gainedPending {
                    try expect(queue.motion(motion))
                    break
                }
                if protocolVersion == 2 {
                    // The headless C-owner adapter does not support PAN. Reject each wire record before the generic queue can
                    // merge it with a wheel/absolute record or cancel it against an opposite PAN; regular v1/v2 queues retain
                    // their established coalescing behavior.
                    if rejectPanRecordsBeforeQueueMerge, motion.pan != 0 {
                        rejectedV2PanRecords &+= 1
                        break
                    }
                    var current = motion
                    if current.absValid, mode()?.modeChangeCount != current.modeChangeCount {
                        staleV2AbsoluteRecords &+= 1
                        current.modeChangeCount = 0
                        current.absX = 0
                        current.absY = 0
                        current.absWidth = 0
                        current.absHeight = 0
                        current.absValid = false
                        lastCurrentV2PointerEpoch = nil
                    }
                    if current.absValid || current.wheel != 0 || current.pan != 0 {
                        let outcome = queue.motion(current)
                        try expect(outcome)
                        if current.absValid, outcome == .queued || outcome == .merged {
                            lastCurrentV2PointerEpoch = current.modeChangeCount
                        } else if !current.absValid {
                            // A wheel-only record may merge into a position record and replace its absolute fields.
                            // Require a fresh position before the next button DOWN.
                            lastCurrentV2PointerEpoch = nil
                        }
                    }
                    break
                }
                switch try motion.reconciled(with: mode()) {
                case let .keep(value): try expect(queue.motion(value))
                case .dropEmpty: break
                }
            case .version, .accept, .status:
                throw InputProtocolError.malformed("kind \(message.kind) is not sent by the UI")
            }
        case .closed:
            break
        }
    }

    /// Sends the deferred ACCEPT; `guestDelivery` is the answer for the profile of the machine. No effect when none is pending.
    func releaseAccept(guestDelivery: Bool) {
        guard isOpen, isAcceptPending, phase == .waitHello else { return }
        isAcceptPending = false
        partial = encode(.accept(flags: guestDelivery ? InputProtocol.acceptGuestDeliveryFlag : 0))
        phase = .running
        flushOutput()
    }

    private func expect(_ outcome: InputQueue.Outcome) throws {
        if case let .violation(reason) = outcome { throw InputProtocolError.malformed(reason) }
    }

    // MARK: Output

    /// Section 7.5: one partially sent message and one waiting STATUS; a new STATUS replaces an unsent one.
    private func flushOutput() {
        while isOpen {
            if partial.isEmpty {
                guard let next = pendingStatus else { return }
                pendingStatus = nil
                partial = next
            }
            switch InputSocket.send(fd: fd, partial) {
            case let .written(count):
                partial.removeFirst(count)
            case .wouldBlock:
                return
            case let .error(code):
                closeChannel(reason: "socket write error \(code)")
                return
            }
        }
    }

    private func reportStatusIfDue(nowNs: UInt64) {
        guard isOpen, phase == .running, countersChanged else { return }
        if let last = lastStatusNs, nowNs < last + InputHostChannel.statusIntervalNs { return }
        pendingStatus = encode(.status(status))
        reportedCounters = (queue.rejectedDowns, queue.mergedMotions, queue.droppedUnfocused)
        lastStatusNs = nowNs
    }

    private func sendVersionReply() {
        guard partial.isEmpty else { return } // a message is cut in the middle: nothing may follow it
        _ = InputSocket.send(fd: fd, encode(.version))
    }

    private func encode(_ message: InputMessage) -> [UInt8] {
        guard protocolVersion == 2 else { return message.encoded() }
        guard let value = InputTransportV2.Message.adapting(message) else { return [] }
        return (try? value.encoded()) ?? []
    }

    // MARK: Closing (section 8.3)

    /// Closes only this channel: FOCUS LOST is queued when the state was FOCUSED (the invariant keeps room for it),
    /// a pending GAINED is cancelled, the descriptor is closed and nothing is read afterwards. The queue stays for the trace.
    func closeChannel(reason: String) {
        guard isOpen else { return }
        switch queue.state {
        case .focused: _ = queue.focus(gained: false)
        case .gainedPending: _ = queue.focus(gained: false)
        case .unfocused: break
        }
        partial = []
        pendingStatus = nil
        Darwin.close(fd)
        fd = -1
        phase = .closed(reason)
        fputs("od-vmhost-smoke: input channel closed: \(reason)\n", stderr)
    }

    // MARK: Test-only trace consumer (section 10)

    private func drainTrace(mode: InputDisplayMode?) {
        while let record = queue.popForConsumer(currentMode: mode) {
            fputs("od-vmhost-smoke: input-trace \(InputHostChannel.describe(record, protocolVersion: protocolVersion))\n", stderr)
        }
    }

    static func describe(_ record: InputRecord, protocolVersion: UInt16 = 1) -> String {
        switch record {
        case let .focus(gained):
            return "FOCUS \(gained ? "GAINED" : "LOST")"
        case let .usage(usage):
            return "USAGE page=\(usage.page) id=\(usage.id) state=\(usage.down ? "DOWN" : "UP")"
        case let .motion(m):
            var text = "MOTION dx=\(m.dx) dy=\(m.dy) wheel=\(m.wheel) pan=\(m.pan)"
            if m.absValid {
                if protocolVersion == 2 {
                    text += " absHID=\(m.absX),\(m.absY) mode=\(m.modeChangeCount)"
                } else {
                    text += " abs=\(m.absX),\(m.absY) size=\(m.absWidth)x\(m.absHeight) mode=\(m.modeChangeCount)"
                }
            } else {
                text += " abs=none"
            }
            return text
        }
    }
}
