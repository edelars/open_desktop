import Foundation

/// Serial-owner C3 lifetime ledger; the caller executes all events on one
/// executor and sends XPC replies only after leaving that executor's lock.
public struct IOSurfaceGPULeaseState {
    public typealias Token = IOSurfaceGPUWire.Token
    public struct Frame {
        public let token: Token
        public var staged = true
        public var shown = false
        public var cpuReaders = 0
        public var gpuReaders: Set<UInt64> = []
        public var presentationPending: Set<UInt64> = []
        public var presentedReplyPending = false
        public var presented = false
    }
    public let descriptor: IOSurfaceGPUWire.Descriptor
    public private(set) var terminal = false
    public private(set) var draining = false
    public private(set) var frames: [Frame?] = [nil, nil]
    private var expectedLease: UInt64 = 1
    private var lastGeneration: UInt64 = 0
    private var nextReservation: UInt64 = 1
    private var reordered: Token?
    private var drainTokens: [Token] = []
    private var drainAccounted: [Token] = []
    private var completed: [Token] = []

    public init(descriptor: IOSurfaceGPUWire.Descriptor) { self.descriptor = descriptor }
    /// Returns admitted tokens, possibly empty while waiting for one preceding
    /// PRESENT. Owner retains the corresponding reply and absolute deadline.
    public mutating func receive(_ token: Token) -> [Token]? {
        guard !terminal, token.identity == descriptor.identity, token.modeEpoch == descriptor.modeEpoch,
              (!draining || drainTokens.contains(token)), token.lease >= expectedLease,
              expectedLease < UInt64.max else { _ = fail(); return nil }
        if token.lease != expectedLease {
            guard token.lease == expectedLease + 1, reordered == nil,
                  frames[Int(token.slot)] == nil else { _ = fail(); return nil }
            reordered = token; return []
        }
        guard reordered?.slot != token.slot, admit(token) else { _ = fail(); return nil }
        var accepted = [token]
        if let queued = reordered {
            reordered = nil
            guard admit(queued) else { return nil }
            accepted.append(queued)
        }
        return accepted
    }
    public mutating func admit(_ token: Token) -> Bool {
        guard !terminal, token.identity == descriptor.identity, token.modeEpoch == descriptor.modeEpoch,
              token.lease == expectedLease, expectedLease < UInt64.max, token.generation > lastGeneration,
              frames[Int(token.slot)] == nil, (!draining || drainTokens.contains(token)) else { return fail() }
        expectedLease += 1; lastGeneration = token.generation
        var frame = Frame(token: token)
        if draining { frame.staged = false }
        frames[Int(token.slot)] = frame
        return true
    }
    public mutating func show(_ token: Token) -> Bool {
        guard !terminal, !draining, let slot = slot(token), frames[slot]!.staged,
              !frames.contains(where: { $0?.shown == true }) else { return fail() }
        frames[slot]!.staged = false; frames[slot]!.shown = true; return true
    }
    public mutating func retire(_ token: Token) -> Bool {
        guard !terminal, let slot = slot(token), frames[slot]!.shown || frames[slot]!.staged else { return fail() }
        frames[slot]!.shown = false; frames[slot]!.staged = false; return true
    }
    public mutating func reserveGPU(_ token: Token, expectsPresentation: Bool) -> UInt64? {
        guard !terminal, !draining, let slot = slot(token), frames[slot]!.shown,
              nextReservation < UInt64.max else { _ = fail(); return nil }
        let id = nextReservation; nextReservation += 1; frames[slot]!.gpuReaders.insert(id)
        if expectsPresentation && !frames[slot]!.presented { frames[slot]!.presentationPending.insert(id) }
        return id
    }
    /// Offscreen sampling of a staged frame does not make it shown or presented.
    public mutating func reserveStagedGPU(_ token: Token) -> UInt64? {
        guard !terminal, !draining, let slot = slot(token), frames[slot]!.staged,
              nextReservation < UInt64.max else { _ = fail(); return nil }
        let id = nextReservation; nextReservation += 1; frames[slot]!.gpuReaders.insert(id)
        return id
    }
    public mutating func gpuCompleted(_ token: Token, reservation: UInt64, success: Bool) -> Bool {
        guard !terminal, success, let slot = slot(token), frames[slot]!.gpuReaders.remove(reservation) != nil else { return fail() }
        return true
    }
    public mutating func presentationResolved(_ token: Token, reservation: UInt64, positive: Bool) -> Bool {
        guard !terminal, positive, let slot = slot(token), frames[slot]!.presentationPending.remove(reservation) != nil else { return fail() }
        if !frames[slot]!.presented { frames[slot]!.presented = true; frames[slot]!.presentedReplyPending = true }
        return true
    }
    public mutating func presentationDropped(_ token: Token, reservation: UInt64) -> Bool {
        guard !terminal, let slot = slot(token), frames[slot]!.presentationPending.remove(reservation) != nil else { return fail() }
        return true
    }
    public mutating func presentedAcknowledged(_ token: Token) -> Bool {
        guard !terminal, let slot = slot(token), frames[slot]!.presentedReplyPending else { return fail() }
        frames[slot]!.presentedReplyPending = false; return true
    }
    public mutating func beginDrain(_ tokens: [Token]) -> Bool {
        guard !terminal, !draining, tokens.count <= 2, tokens.allSatisfy({ $0.identity == descriptor.identity }),
              Set(tokens.map(\.lease)).count == tokens.count,
              tokens.map(\.lease) == tokens.map(\.lease).sorted(),
              frames.compactMap({ $0?.token }).allSatisfy({ tokens.contains($0) }),
              reordered.map({ tokens.contains($0) }) ?? true else { return fail() }
        draining = true; drainTokens = tokens; drainAccounted = tokens.filter { completed.contains($0) }
        for i in frames.indices where frames[i] != nil { frames[i]!.shown = false; frames[i]!.staged = false }
        return true
    }
    public func mayRelease(_ token: Token) -> Bool {
        guard !terminal, let i = slot(token), let f = frames[i] else { return false }
        return !f.staged && !f.shown && f.cpuReaders == 0 && f.gpuReaders.isEmpty && f.presentationPending.isEmpty && !f.presentedReplyPending
    }
    public mutating func release(_ token: Token) -> Bool {
        guard mayRelease(token), let i = slot(token) else { return fail() }
        frames[i] = nil; completed.append(token)
        // At most two tokens can be listed for any drain. Retain the last two
        // completions to account for replies still in flight to the producer.
        if completed.count > 2 { completed.removeFirst() }
        if draining && drainTokens.contains(token) { drainAccounted.append(token) }
        return true
    }
    public var drainComplete: Bool {
        draining && !terminal && reordered == nil && frames.allSatisfy({ $0 == nil }) && drainTokens.allSatisfy { drainAccounted.contains($0) }
    }
    public mutating func closeTerminal() { terminal = true }
    private func slot(_ token: Token) -> Int? {
        let i = Int(token.slot); return frames.indices.contains(i) && frames[i]?.token == token ? i : nil
    }
    @discardableResult private mutating func fail() -> Bool { terminal = true; return false }
}
