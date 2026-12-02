import AppKit
import CryptoKit
import Foundation
import IOSurface
import Metal
import ODDisplay
import ODShared
import QuartzCore

/// Private C3 test receiver. The serial queue is the single owner of frame
/// state; AppKit, GPU and XPC callbacks only enqueue token-bound events.
final class IOSurfaceGPUFrameReceiver: IOSurfaceGPUReceiver {
    struct OffscreenReleaseGate {
        let hold: Bool
        private(set) var capacityChecked = false
        private(set) var gpuComplete = false
        var mayRelease: Bool { !hold && capacityChecked && gpuComplete }
        mutating func checkCapacity() -> Bool { guard !capacityChecked else { return false }; capacityChecked = true; return true }
        mutating func finishGPU() { gpuComplete = true }
    }
    enum RetryDecision: Equatable { case ignore, fail, retry }
    static func activeWindowGate(visible: Bool, key: Bool, appActive: Bool,
                                 foregroundPID: Int32, processID: Int32) -> Bool {
        visible && key && appActive && foregroundPID == processID
    }
    static func requestBeforeDeadline(_ now: UInt64, _ deadline: UInt64) -> Bool { now < deadline }
    static func retryDecision(closed: Bool, windowClosing: Bool, draining: Bool, currentToken: Bool,
                              deadline: UInt64, now: UInt64) -> RetryDecision {
        if closed || windowClosing || draining || !currentToken { return .ignore }
        return now < deadline ? .retry : .fail
    }
    private struct Pending {
        let token: IOSurfaceGPUWire.Token
        let request: Data
        let expected: String
        let reply: (Data) -> Void
        let deadline: UInt64
    }
    private let q = DispatchQueue(label: "dev.opendesk.c3.consumer")
    private let queueKey = DispatchSpecificKey<Bool>()
    private let run: UUID
    private let epoch: UInt64
    private let helper: IOSurfaceGPUHelperRPC
    private let failRun: () -> Void
    private let layer: CAMetalLayer
    private let offscreen: Bool
    private let offscreenHold: Bool
    private let offscreenComplete: () -> Void
    private var state: IOSurfaceGPULeaseState?
    private var probe: GPUFrameProbe?
    private var surfaces: [IOSurface] = []
    private var pending: [UInt64: Pending] = [:]
    private var buffered: [UInt64: (Data, (Data) -> Void, UInt64)] = [:]
    private var drainingReply: ((Data) -> Void)?
    private var drainingData: Data?
    private var drainDeadline: UInt64 = 0
    private var closed = false
    private var windowClosing = false
    private var redrawn = false
    private var offscreenGate: OffscreenReleaseGate
    private var presentationAttempts: [UInt64: Int] = [:]
    private let rawHashes: [UInt64: String] = [
        2: "5fb54a52d1ff462760e082c3affd1c70184d14b36c32b805cf531bba28347279",
        3: "c496aeb060e1332889e16df0e7374e97ec40b98cb9231342dd96f01b3c3b2e27",
        4: "ce8d0b31eed3a2a78cc828b265788551a28734e80fc823f96a0ade93d42438a1"]
    init(run: UUID, epoch: UInt64, helper: IOSurfaceGPUHelperRPC, layer: CAMetalLayer,
         offscreen: Bool = false, offscreenHold: Bool = false, offscreenComplete: @escaping () -> Void = {}, fail: @escaping () -> Void) {
        self.run = run; self.epoch = epoch; self.helper = helper; self.layer = layer; self.failRun = fail
        self.offscreen = offscreen; self.offscreenHold = offscreenHold; self.offscreenComplete = offscreenComplete
        self.offscreenGate = OffscreenReleaseGate(hold: offscreenHold)
        q.setSpecific(key: queueKey, value: true)
    }
    private func fail(_ line: Int = #line) {
        guard !closed else { return }; closed = true; state?.closeTerminal()
        fputs("C3 RECEIVER TERMINAL line=\(line)\n", stderr); failRun()
    }
    /// Call only from the main queue immediately before requesting a drawable.
    private func activeKeyWindow() -> NSWindow? {
        let window = NSApplication.shared.windows.first { $0.contentView?.layer === layer }
        let foreground = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
        guard Self.activeWindowGate(visible: window?.isVisible == true, key: window?.isKeyWindow == true,
                                    appActive: NSApplication.shared.isActive, foregroundPID: foreground,
                                    processID: getpid()) else { return nil }
        return window
    }
    private func scheduleDeadline(_ deadline: UInt64, condition: @escaping () -> Bool) {
        q.asyncAfter(deadline: DispatchTime(uptimeNanoseconds: deadline)) { [weak self] in
            guard let self, !self.closed, condition() else { return }; self.fail()
        }
    }
    func install(_ bytes: Data, surfaces offered: [IOSurface], reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        q.async {
            var runBytes = self.run.uuid; let expectedRun = withUnsafeBytes(of: &runBytes) { Data($0) }
            guard !self.closed, DispatchTime.now().uptimeNanoseconds < deadline, self.state == nil, let d = IOSurfaceGPUWire.decodeDescriptor(bytes),
                  d.identity.run == expectedRun, d.identity.epoch == self.epoch,
                  let p = try? GPUFrameProbe(surfaces: offered), let ok = IOSurfaceGPUWire.successReply(bytes),
                  DispatchTime.now().uptimeNanoseconds < deadline else { self.fail(); return }
            self.state = IOSurfaceGPULeaseState(descriptor: d); self.surfaces = offered; self.probe = p
            fputs("C3 IMPORTS=2 TEXTURES=2 SLOT0=\(IOSurfaceGetID(offered[0] as IOSurfaceRef)) SLOT1=\(IOSurfaceGetID(offered[1] as IOSurfaceRef))\n", stderr)
            reply(ok)
        }
    }
    func present(_ bytes: Data, reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        q.async {
            guard !self.closed, Self.requestBeforeDeadline(DispatchTime.now().uptimeNanoseconds, deadline), let token = IOSurfaceGPUWire.decodeToken(bytes), self.buffered[token.lease] == nil,
                  self.pending[token.lease] == nil, var s = self.state,
                  let accepted = s.receive(token) else { self.fail(); return }
            self.buffered[token.lease] = (bytes, reply, deadline); self.state = s
            self.scheduleDeadline(deadline) { self.buffered[token.lease] != nil || self.pending[token.lease] != nil }
            for t in accepted {
                guard let item = self.buffered.removeValue(forKey: t.lease), DispatchTime.now().uptimeNanoseconds < item.2,
                      self.prepare(t, item: item) else { self.fail(); return }
                if self.state?.draining == true { _ = self.releaseIfPossible(t) }
            }
            self.drive()
        }
    }
    private func prepare(_ token: IOSurfaceGPUWire.Token, item: (Data, (Data) -> Void, UInt64)) -> Bool {
        let surface = surfaces[Int(token.slot)]
        guard surface.lock(options: .readOnly, seed: nil) == 0 else { return false }
        guard UInt(bitPattern: surface.baseAddress) != 0 else { _ = surface.unlock(options: .readOnly, seed: nil); return false }
        let raw = Data(bytes: surface.baseAddress, count: 1_228_800)
        guard surface.unlock(options: .readOnly, seed: nil) == 0 else { return false }
        let hash = SHA256.hash(data: raw).map { String(format: "%02x", $0) }.joined()
        guard rawHashes[token.generation] == hash else { return false }
        var canonical = raw; canonical.withUnsafeMutableBytes { bytes in
            guard let p = bytes.bindMemory(to: UInt8.self).baseAddress else { return }
            for i in Swift.stride(from: 3, to: raw.count, by: 4) { p[i] = 255 }
        }
        let expected = SHA256.hash(data: canonical).map { String(format: "%02x", $0) }.joined()
        pending[token.lease] = Pending(token: token, request: item.0, expected: expected, reply: item.1, deadline: item.2)
        let wire = item.0.map { String(format: "%02x", $0) }.joined()
        fputs("C3 RAW generation=\(token.generation) slot=\(token.slot) sha256=\(hash) surface=\(IOSurfaceGetID(surface as IOSurfaceRef)) token=\(wire)\n", stderr)
        return true
    }
    private func drive() {
        guard !closed, !windowClosing, var s = state else { return }
        if offscreen { driveOffscreen(&s); return }
        // A shown lease remains held until its GPU and presented exchanges finish.
        if let shown = s.frames.compactMap({ $0 }).first(where: { $0.shown }) {
            guard shown.presented, !shown.presentedReplyPending, shown.gpuReaders.isEmpty, shown.presentationPending.isEmpty,
                  s.frames.contains(where: { $0?.staged == true }) else { return }
            guard s.retire(shown.token) else { fail(); return }; state = s
            guard releaseIfPossible(shown.token) else { return }
            guard let next = state else { return }; s = next
        }
        guard let frame = s.frames.compactMap({ $0 }).first(where: { $0.staged }), let probe = probe else { finishDrain(); return }
        let token = frame.token
        guard let item = pending[token.lease], DispatchTime.now().uptimeNanoseconds < item.deadline else { fail(); return }
        guard s.show(token), let reservation = s.reserveGPU(token, expectsPresentation: true) else { fail(); return }
        state = s
        DispatchQueue.main.async {
            let window = NSApplication.shared.windows.first { $0.contentView?.layer === self.layer }
            let front = NSWorkspace.shared.frontmostApplication?.processIdentifier ?? -1
            fputs("C3 WINDOW id=\(window?.windowNumber ?? -1) visible=\(window?.isVisible ?? false) activeSpace=\(window?.isOnActiveSpace ?? false) key=\(window?.isKeyWindow ?? false) appActive=\(NSApplication.shared.isActive) pid=\(getpid()) foreground=\(front)\n", stderr)
            guard Self.activeWindowGate(visible: window?.isVisible == true, key: window?.isKeyWindow == true,
                                        appActive: NSApplication.shared.isActive, foregroundPID: front,
                                        processID: getpid()) else { self.q.async { self.fail() }; return }
            guard let drawable = self.layer.nextDrawable() else { self.q.async { self.fail() }; return }
            do {
                try probe.render(slot: Int(token.slot), token: IOSurfaceGPUWire.token(token), drawable: drawable,
                    completion: { result in self.q.async { self.gpuDone(token, reservation: reservation, result: result) } },
                    presented: { wire, time in self.q.async { self.didPresent(token, reservation: reservation, wire: wire, time: time) } })
            } catch { self.q.async { self.fail() } }
        }
    }
    private func driveOffscreen(_ s: inout IOSurfaceGPULeaseState) {
        guard let frame = s.frames.compactMap({ $0 }).first(where: { $0.staged }), let probe else { finishDrain(); return }
        guard frame.gpuReaders.isEmpty, let item = pending[frame.token.lease],
              DispatchTime.now().uptimeNanoseconds < item.deadline,
              let reservation = s.reserveStagedGPU(frame.token) else { return }
        let token = frame.token; state = s
        do {
            try probe.render(slot: Int(token.slot), token: IOSurfaceGPUWire.token(token), completion: { result in
                self.q.async { self.offscreenDone(token, reservation: reservation, result: result) }
            }, presented: { _, _ in self.q.async { self.fail() } })
        } catch { fail() }
    }
    private func offscreenDone(_ token: IOSurfaceGPUWire.Token, reservation: UInt64, result: Result<GPUFrameProbe.Readback, Error>) {
        guard !closed, let item = pending[token.lease], DispatchTime.now().uptimeNanoseconds < item.deadline,
              var s = state, case .success(let readback) = result, readback.token == item.request,
              readback.sha256 == item.expected, s.gpuCompleted(token, reservation: reservation, success: true) else { fail(); return }
        if !s.draining { guard s.retire(token) else { fail(); return } }
        state = s
        let wire = item.request.map { String(format: "%02x", $0) }.joined()
        fputs("C3 OFFSCREEN generation=\(token.generation) slot=\(token.slot) canonical_sha256=\(readback.sha256) token=\(wire)\n", stderr)
        if token.generation == 3, let first = s.frames.compactMap({ $0 }).first(where: { $0.token.generation == 2 }) {
            if offscreenHold { fputs("C3 OFFSCREEN HELD BOTH_LEASED\n", stderr); fflush(stderr); return }
            offscreenGate.finishGPU()
            if offscreenGate.mayRelease { guard releaseIfPossible(first.token) else { return } }
        }
        if token.generation == 4 {
            if let second = state?.frames.compactMap({ $0 }).first(where: { $0.token.generation == 3 }) {
                guard releaseIfPossible(second.token) else { return }
            }
            offscreenComplete()
        }
        if state?.draining == true { _ = releaseIfPossible(token); finishDrain() } else { drive() }
    }
    func allowOffscreenRelease() {
        q.async {
            guard !self.closed, self.offscreen, self.offscreenGate.checkCapacity() else { self.fail(); return }
            if self.offscreenGate.mayRelease,
               let first = self.state?.frames.compactMap({ $0 }).first(where: { $0.token.generation == 2 }) {
                _ = self.releaseIfPossible(first.token)
            }
        }
    }
    private func gpuDone(_ token: IOSurfaceGPUWire.Token, reservation: UInt64, result: Result<GPUFrameProbe.Readback, Error>) {
        guard !closed, let item = pending[token.lease], var s = state,
              case .success(let readback) = result, readback.token == item.request,
              readback.sha256 == item.expected, s.gpuCompleted(token, reservation: reservation, success: true) else { fail(); return }
        let wire = IOSurfaceGPUWire.token(token).map { String(format: "%02x", $0) }.joined()
        fputs("C3 GPU generation=\(token.generation) slot=\(token.slot) lease=\(token.lease) canonical_sha256=\(readback.sha256) token=\(wire)\n", stderr)
        state = s; if s.draining { _ = releaseIfPossible(token); finishDrain() } else { drive() }
    }
    private func didPresent(_ token: IOSurfaceGPUWire.Token, reservation: UInt64, wire: Data, time: Double) {
        let wireHex = wire.map { String(format: "%02x", $0) }.joined()
        fputs("C3 PRESENT CALLBACK generation=\(token.generation) slot=\(token.slot) lease=\(token.lease) presentedTime=\(time) tokenMatch=\(wire == IOSurfaceGPUWire.token(token)) token=\(wireHex)\n", stderr)
        if !closed, wire == IOSurfaceGPUWire.token(token), time == 0, var current = state,
           current.presentationDropped(token, reservation: reservation), !current.draining,
           let item = pending[token.lease], DispatchTime.now().uptimeNanoseconds < item.deadline,
           (presentationAttempts[token.lease] ?? 0) < 4 {
            state = current; presentationAttempts[token.lease, default: 0] += 1
            q.asyncAfter(deadline: .now() + 0.1) { self.retryPresentation(token) }
            return
        }
        guard !closed, let item = pending[token.lease], DispatchTime.now().uptimeNanoseconds < item.deadline,
              wire == IOSurfaceGPUWire.token(token), time.isFinite, time > 0, time < Double(UInt64.max) / 1e9,
              var s = state, s.presentationResolved(token, reservation: reservation, positive: true),
              let request = IOSurfaceGPUWire.presentedRequest(token: token, timeNs: UInt64(time * 1e9)) else { fail(); return }
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        state = s; helper.presented(request) { response in self.q.async {
            guard !self.closed, DispatchTime.now().uptimeNanoseconds < deadline, IOSurfaceGPUWire.isSuccess(response, request: request), var current = self.state,
                  current.presentedAcknowledged(token) else { self.fail(); return }
            let wire = IOSurfaceGPUWire.token(token).map { String(format: "%02x", $0) }.joined()
            self.state = current; fputs("C3 PRESENTED generation=\(token.generation) slot=\(token.slot) lease=\(token.lease) presentedTime=\(time) token=\(wire)\n", stderr)
            if token.generation == 2 && !self.redrawn && !current.draining {
                self.redrawn = true; self.redraw(token); return
            }
            if current.draining { _ = self.releaseIfPossible(token); self.finishDrain() } else { self.drive() }
        } }
    }
    private func retryPresentation(_ token: IOSurfaceGPUWire.Token) {
        let item = pending[token.lease]
        switch Self.retryDecision(closed: closed, windowClosing: windowClosing, draining: state?.draining == true,
                                  currentToken: item?.token == token, deadline: item?.deadline ?? 0,
                                  now: DispatchTime.now().uptimeNanoseconds) {
        case .ignore: return
        case .fail: fail(); return
        case .retry: break
        }
        guard let item, item.token == token, DispatchTime.now().uptimeNanoseconds < item.deadline,
              var current = state, let reservation = current.reserveGPU(token, expectsPresentation: true),
              let probe else { fail(); return }
        state = current
        DispatchQueue.main.async {
            guard self.activeKeyWindow() != nil else { self.q.async { self.fail() }; return }
            guard let drawable = self.layer.nextDrawable() else { self.q.async { self.fail() }; return }
            do {
                try probe.render(slot: Int(token.slot), token: IOSurfaceGPUWire.token(token), drawable: drawable,
                    completion: { result in self.q.async { self.gpuDone(token, reservation: reservation, result: result) } },
                    presented: { wire, time in self.q.async { self.didPresent(token, reservation: reservation, wire: wire, time: time) } })
            } catch { self.q.async { self.fail() } }
        }
    }
    private func redraw(_ token: IOSurfaceGPUWire.Token) {
        guard let item = pending[token.lease], DispatchTime.now().uptimeNanoseconds < item.deadline,
              var s = state, let reservation = s.reserveGPU(token, expectsPresentation: true), let probe else { fail(); return }
        state = s
        DispatchQueue.main.async {
            guard let window = self.activeKeyWindow() else {
                self.q.async { self.fail() }; return
            }
            window.setContentSize(NSSize(width: 800, height: 600))
            self.layer.drawableSize = CGSize(width: 800, height: 600)
            guard let drawable = self.layer.nextDrawable() else { self.q.async { self.fail() }; return }
            do {
                try probe.render(slot: Int(token.slot), token: IOSurfaceGPUWire.token(token), drawable: drawable,
                    completion: { result in self.q.async {
                        guard !self.closed, let item = self.pending[token.lease], var current = self.state,
                              case .success(let readback) = result, readback.token == item.request,
                              readback.sha256 == item.expected,
                              current.gpuCompleted(token, reservation: reservation, success: true) else { self.fail(); return }
                        let wire = IOSurfaceGPUWire.token(token).map { String(format: "%02x", $0) }.joined()
                        self.state = current; fputs("C3 RESIZE REDRAW generation=\(token.generation) slot=\(token.slot) lease=\(token.lease) canonical_sha256=\(readback.sha256) token=\(wire)\n", stderr)
                        if current.draining { _ = self.releaseIfPossible(token); self.finishDrain() } else { self.drive() }
                    } }, presented: { wire, time in self.q.async {
                        let expected = IOSurfaceGPUWire.token(token)
                        guard !self.closed, wire == expected, time.isFinite, time > 0,
                              var current = self.state,
                              current.presentationResolved(token, reservation: reservation, positive: true) else { self.fail(); return }
                        self.state = current
                        let tokenHex = wire.map { String(format: "%02x", $0) }.joined()
                        fputs("C3 RESIZE REDRAW PRESENTED generation=\(token.generation) slot=\(token.slot) lease=\(token.lease) presentedTime=\(time) token=\(tokenHex)\n", stderr)
                        if current.draining { _ = self.releaseIfPossible(token); self.finishDrain() } else { self.drive() }
                    } })
            } catch { self.q.async { self.fail() } }
        }
    }
    @discardableResult private func releaseIfPossible(_ token: IOSurfaceGPUWire.Token) -> Bool {
        guard var s = state, s.mayRelease(token) else { return true }
        guard let p = pending.removeValue(forKey: token.lease), DispatchTime.now().uptimeNanoseconds < p.deadline,
              s.release(token), let response = IOSurfaceGPUWire.successReply(p.request) else { fail(); return false }
        state = s; p.reply(response); fputs("C3 RELEASE generation=\(token.generation) slot=\(token.slot)\n", stderr); return true
    }
    func drain(_ snapshot: Data, reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        q.async {
            guard !self.closed, let (identity, tokens) = IOSurfaceGPUWire.decodeDrain(snapshot), var s = self.state,
                  identity == s.descriptor.identity, self.drainingReply == nil, s.beginDrain(tokens) else { self.fail(); return }
            guard DispatchTime.now().uptimeNanoseconds < deadline else { self.fail(); return }
            self.state = s; self.drainingData = snapshot; self.drainingReply = reply; self.drainDeadline = deadline
            self.scheduleDeadline(deadline) { self.drainingReply != nil }
            for f in s.frames.compactMap({ $0 }) { _ = self.releaseIfPossible(f.token) }
            self.finishDrain()
        }
    }
    private func finishDrain() {
        guard !closed, let s = state, s.drainComplete, let data = drainingData, let reply = drainingReply,
              let ok = IOSurfaceGPUWire.successReply(data) else { return }
        guard DispatchTime.now().uptimeNanoseconds < drainDeadline else { fail(); return }
        drainingReply = nil; drainingData = nil; reply(ok); fputs("C3 DRAIN PASS\n", stderr)
    }
    func closePool(_ identity: Data, reply: @escaping (Data) -> Void) {
        let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
        q.async {
            guard !self.closed, DispatchTime.now().uptimeNanoseconds < deadline, let id = IOSurfaceGPUWire.decodeClose(identity), let state = self.state,
                  id == state.descriptor.identity, state.drainComplete,
                  let ok = IOSurfaceGPUWire.successReply(identity), DispatchTime.now().uptimeNanoseconds < deadline else { self.fail(); return }
            self.closed = true; self.surfaces.removeAll(); self.probe = nil; self.state = nil
            reply(ok); fputs("C3 CLOSE IMPORTS=2 DROPS=2 TEXTURES=2 RELEASED\n", stderr)
        }
    }
    func close() {
        let terminal = { self.closed = true; self.state?.closeTerminal(); self.probe = nil; self.surfaces.removeAll() }
        if DispatchQueue.getSpecific(key: queueKey) == true { terminal() } else { q.sync(execute: terminal) }
    }
    func windowClosed() {
        q.async {
            guard !self.closed, !self.windowClosing, let s = self.state else { self.fail(); return }
            self.windowClosing = true
            let request = IOSurfaceGPUWire.requestDrainRecord(s.descriptor.identity)
            let deadline = DispatchTime.now().uptimeNanoseconds + 5_000_000_000
            var waiting = true
            self.scheduleDeadline(deadline) { waiting }
            self.helper.requestDrain(request) { response in self.q.async {
                guard !self.closed, waiting, DispatchTime.now().uptimeNanoseconds < deadline,
                      IOSurfaceGPUWire.isSuccess(response, request: request) else { self.fail(); return }
                waiting = false
            } }
        }
    }
}
