import XCTest
@testable import ODShared
@testable import OpenDesktop

final class IOSurfaceGPUWireTests: XCTestCase {
    private func setup() -> (IOSurfaceGPUWire.Descriptor, IOSurfaceGPUWire.Token, IOSurfaceGPUWire.Token) {
        let identity = IOSurfaceGPUWire.Identity(runUUID: UUID(), epoch: 3, poolUUID: UUID())!
        let descriptor = IOSurfaceGPUWire.Descriptor(identity: identity, modeEpoch: 1)!
        return (descriptor,
                IOSurfaceGPUWire.Token(identity: identity, modeEpoch: 1, slot: 0, generation: 2, lease: 1)!,
                IOSurfaceGPUWire.Token(identity: identity, modeEpoch: 1, slot: 1, generation: 3, lease: 2)!)
    }
    func testWireRejectsVersionAndMalformedSnapshots() {
        let (d, a, b) = setup()
        XCTAssertNil(IOSurfaceGPUWire.decodeDescriptor(d.encode()))
        XCTAssertNil(IOSurfaceFrameWire.Descriptor.decode(IOSurfaceGPUWire.descriptor(d)))
        let encoded = IOSurfaceGPUWire.drainRequest(identity: d.identity, tokens: [a, b])!
        XCTAssertEqual(encoded.count, 200)
        XCTAssertEqual(IOSurfaceGPUWire.decodeDrain(encoded)?.1, [a, b])
        XCTAssertNil(IOSurfaceGPUWire.drainRequest(identity: d.identity, tokens: [b, a]))
        var malformed = encoded; malformed[52] = 1
        XCTAssertNil(IOSurfaceGPUWire.decodeDrain(malformed))
        let evidence = IOSurfaceGPUWire.presentedRequest(token: a, timeNs: 123)!
        XCTAssertEqual(IOSurfaceGPUWire.decodePresented(evidence)?.0, a)
        XCTAssertEqual(IOSurfaceGPUWire.decodePresented(evidence)?.1, 123)
        XCTAssertNil(IOSurfaceGPUWire.presentedRequest(token: a, timeNs: 0))
        let response = IOSurfaceGPUWire.successReply(encoded)!
        XCTAssertTrue(IOSurfaceGPUWire.isSuccess(response, request: encoded))
        XCTAssertFalse(IOSurfaceGPUWire.isSuccess(response.dropLast(), request: encoded))
    }
    func testShownAndGpuAndDrawableCallbackAllGateRelease() {
        let (d, a, _) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertTrue(s.admit(a)); XCTAssertTrue(s.show(a))
        let r1 = s.reserveGPU(a, expectsPresentation: true)!
        let r2 = s.reserveGPU(a, expectsPresentation: false)!
        XCTAssertTrue(s.gpuCompleted(a, reservation: r1, success: true))
        XCTAssertTrue(s.gpuCompleted(a, reservation: r2, success: true))
        XCTAssertFalse(s.mayRelease(a)) // shown and callback pending
        XCTAssertTrue(s.retire(a)); XCTAssertFalse(s.mayRelease(a))
        XCTAssertTrue(s.presentationResolved(a, reservation: r1, positive: true))
        XCTAssertFalse(s.mayRelease(a)); XCTAssertTrue(s.presentedAcknowledged(a))
        XCTAssertTrue(s.mayRelease(a)); XCTAssertTrue(s.release(a))
    }
    func testDrainBeforeUnseenTokenAndLocallyReleasedToken() {
        let (d, a, b) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertTrue(s.admit(a)); XCTAssertTrue(s.retire(a)); XCTAssertTrue(s.release(a))
        XCTAssertTrue(s.beginDrain([a, b])); XCTAssertFalse(s.drainComplete)
        XCTAssertTrue(s.admit(b)); XCTAssertTrue(s.release(b)); XCTAssertTrue(s.drainComplete)
    }
    func testFailedGpuOrOldTokenNeverReleases() {
        let (d, a, _) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertTrue(s.admit(a)); XCTAssertTrue(s.show(a)); let r = s.reserveGPU(a, expectsPresentation: false)!
        XCTAssertFalse(s.gpuCompleted(a, reservation: r, success: false)); XCTAssertTrue(s.terminal)
        XCTAssertFalse(s.release(a)); XCTAssertFalse(s.mayRelease(a))
    }
    func testOutOfOrderPresentWithDrainSnapshot() {
        let (d, a, b) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertEqual(s.receive(b), [])
        XCTAssertTrue(s.beginDrain([a, b])); XCTAssertFalse(s.drainComplete)
        XCTAssertEqual(s.receive(a), [a, b])
        XCTAssertTrue(s.release(a)); XCTAssertTrue(s.release(b)); XCTAssertTrue(s.drainComplete)
    }
    func testDroppedDrawableDrainAndLateReservation() {
        let (d, a, _) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertTrue(s.admit(a)); XCTAssertTrue(s.show(a))
        let reservation = s.reserveGPU(a, expectsPresentation: true)!
        XCTAssertTrue(s.presentationDropped(a, reservation: reservation))
        XCTAssertTrue(s.beginDrain([a])); XCTAssertFalse(s.mayRelease(a))
        XCTAssertTrue(s.gpuCompleted(a, reservation: reservation, success: true))
        XCTAssertTrue(s.release(a)); XCTAssertTrue(s.drainComplete)
        XCTAssertNil(s.reserveGPU(a, expectsPresentation: true))
    }
    func testDelayedRetryIsIgnoredAfterDrainAndExpiresBeforeReservation() {
        XCTAssertTrue(IOSurfaceGPUFrameReceiver.requestBeforeDeadline(19, 20))
        XCTAssertFalse(IOSurfaceGPUFrameReceiver.requestBeforeDeadline(20, 20))
        XCTAssertEqual(IOSurfaceGPUFrameReceiver.retryDecision(closed: false, windowClosing: false, draining: true,
                                                                currentToken: true, deadline: 20, now: 10), .ignore)
        XCTAssertEqual(IOSurfaceGPUFrameReceiver.retryDecision(closed: false, windowClosing: false, draining: false,
                                                                currentToken: false, deadline: 20, now: 10), .ignore)
        XCTAssertEqual(IOSurfaceGPUFrameReceiver.retryDecision(closed: false, windowClosing: false, draining: false,
                                                                currentToken: true, deadline: 20, now: 20), .fail)
        XCTAssertEqual(IOSurfaceGPUFrameReceiver.retryDecision(closed: false, windowClosing: false, draining: false,
                                                                currentToken: true, deadline: 20, now: 19), .retry)
    }
    func testOffscreenSmokeSkipsWindowGateAndWindowDrawsRequireForegroundKeyWindow() {
        XCTAssertTrue(IOSurfaceGPUSmoke.windowGateSatisfied(offscreen: true, visible: false, key: false,
                                                            appActive: false, foregroundPID: -1, processID: 42))
        XCTAssertTrue(IOSurfaceGPUFrameReceiver.activeWindowGate(visible: true, key: true, appActive: true,
                                                                 foregroundPID: 42, processID: 42))
        XCTAssertFalse(IOSurfaceGPUFrameReceiver.activeWindowGate(visible: true, key: false, appActive: true,
                                                                  foregroundPID: 42, processID: 42))
        XCTAssertFalse(IOSurfaceGPUFrameReceiver.activeWindowGate(visible: true, key: true, appActive: false,
                                                                  foregroundPID: 42, processID: 42))
        XCTAssertFalse(IOSurfaceGPUFrameReceiver.activeWindowGate(visible: true, key: true, appActive: true,
                                                                  foregroundPID: 7, processID: 42))
    }
    func testRedrawCallbackAndGpuCompletionGateReleaseInEitherOrder() {
        let (d, a, _) = setup()
        for presentationFirst in [true, false] {
            var s = IOSurfaceGPULeaseState(descriptor: d)
            XCTAssertTrue(s.admit(a)); XCTAssertTrue(s.show(a))
            let first = s.reserveGPU(a, expectsPresentation: true)!
            XCTAssertTrue(s.gpuCompleted(a, reservation: first, success: true))
            XCTAssertTrue(s.presentationResolved(a, reservation: first, positive: true))
            XCTAssertTrue(s.presentedAcknowledged(a))
            let redraw = s.reserveGPU(a, expectsPresentation: true)!
            XCTAssertTrue(s.retire(a))
            if presentationFirst {
                XCTAssertTrue(s.presentationResolved(a, reservation: redraw, positive: true))
                XCTAssertFalse(s.mayRelease(a))
                XCTAssertTrue(s.gpuCompleted(a, reservation: redraw, success: true))
            } else {
                XCTAssertTrue(s.gpuCompleted(a, reservation: redraw, success: true))
                XCTAssertFalse(s.mayRelease(a))
                XCTAssertTrue(s.presentationResolved(a, reservation: redraw, positive: true))
            }
            XCTAssertTrue(s.mayRelease(a))
            XCTAssertTrue(s.release(a))
        }
    }
    func testOffscreenStagedGpuHoldsLeaseWithoutPresentation() {
        let (d, a, _) = setup(); var s = IOSurfaceGPULeaseState(descriptor: d)
        XCTAssertTrue(s.admit(a)); let reservation = s.reserveStagedGPU(a)!
        XCTAssertTrue(s.retire(a)); XCTAssertFalse(s.mayRelease(a))
        XCTAssertTrue(s.gpuCompleted(a, reservation: reservation, success: true))
        XCTAssertTrue(s.mayRelease(a)); XCTAssertTrue(s.release(a))
    }
    func testCapacityGateDoesNotReleaseUntilBothEventsRegardlessOfOrder() {
        var firstGPU = IOSurfaceGPUFrameReceiver.OffscreenReleaseGate(hold: false)
        firstGPU.finishGPU(); XCTAssertFalse(firstGPU.mayRelease)
        XCTAssertTrue(firstGPU.checkCapacity()); XCTAssertTrue(firstGPU.mayRelease)
        XCTAssertFalse(firstGPU.checkCapacity())
        var firstCapacity = IOSurfaceGPUFrameReceiver.OffscreenReleaseGate(hold: false)
        XCTAssertTrue(firstCapacity.checkCapacity()); XCTAssertFalse(firstCapacity.mayRelease)
        firstCapacity.finishGPU(); XCTAssertTrue(firstCapacity.mayRelease)
        var held = IOSurfaceGPUFrameReceiver.OffscreenReleaseGate(hold: true)
        XCTAssertTrue(held.checkCapacity()); held.finishGPU(); XCTAssertFalse(held.mayRelease)
    }
    func testUnauthenticatedGpuDrainIsRejectedAndClosesService() {
        let (d, a, _) = setup()
        var failures = 0
        let service = IOSurfaceDirectService(capability: Data(repeating: 7, count: 32),
            run: UUID().uuidString, epoch: d.identity.epoch,
            deadline: DispatchTime.now().uptimeNanoseconds + 5_000_000_000,
            onPoolFailure: { failures += 1 })
        var reply: Data?
        service.drainPool(IOSurfaceGPUWire.drainRequest(identity: d.identity, tokens: [a])!) { reply = $0 }
        XCTAssertEqual(reply, Data())
        XCTAssertEqual(failures, 1)
        var ping = true
        service.ping { ping = $0 }
        XCTAssertFalse(ping)
    }
}
