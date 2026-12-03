import XCTest
@testable import ODShared

final class ControlV3Tests: XCTestCase {
    func testPrepareGoldenAndSelector() throws {
        let payload: [UInt8] = [1,0,0,0,0,0,0,0, 3,0, 0,0, 0,0,0,0, 97,45,49]
        let frame = try ControlV3.Frame(kind: .prepareTools, requestID: 1, payload: payload)
        XCTAssertEqual(frame.encoded(), [79,68,67,80, 3,0, 4,0, 1,0,0,0, 19,0,0,0] + payload)
        XCTAssertEqual(try ControlV3.parse(frame.encoded(), direction: .towardHost), frame)
        XCTAssertTrue(frame.validReleaseSelector)
        for release: [UInt8] in [[46], [46,46], [47], [0], [255]] {
            var p = Array(payload.prefix(16)); p[8] = UInt8(release.count); p.append(contentsOf: release)
            XCTAssertFalse(try ControlV3.Frame(kind: .prepareTools, requestID: 1, payload: p).validReleaseSelector)
        }
    }
    func testBadWireAndVersions() throws {
        let frame = try ControlV3.Frame(kind: .hello, requestID: 0, payload: [UInt8](repeating: 0, count: 32))
        let bytes = frame.encoded()
        XCTAssertThrowsError(try ControlV3.parse(bytes, direction: .towardController))
        XCTAssertThrowsError(try ControlV3.parse(bytes, direction: .towardHost, hasAncillary: true))
        XCTAssertThrowsError(try ControlV3.parse(Array(bytes.dropLast()), direction: .towardHost))
        var v2 = bytes; v2[4] = 2
        XCTAssertThrowsError(try ControlV3.parse(v2, direction: .towardHost))
        XCTAssertThrowsError(try ControlV2DecoderTestParseV3(bytes))
        var bad = bytes; bad[28] = 1
        XCTAssertThrowsError(try ControlV3.parse(bad, direction: .towardHost))
    }
    private func ControlV2DecoderTestParseV3(_ bytes: [UInt8]) throws {
        var decoder = ControlV2Decoder(); decoder.append(bytes); _ = try decoder.nextFrame()
    }
    func testConfigurationBoundsAndPadding() throws {
        var p = ControlV2Configure(machineProfile: 64, memoryMiB: 65344).encoded() + [UInt8](repeating: 0, count: 8)
        var f = try ControlV3.Frame(kind: .configure, requestID: 1, payload: p)
        XCTAssertNil(f.invalidConfigurationOffset)
        p[4] = 0x42; p[5] = 0xff
        f = try ControlV3.Frame(kind: .configure, requestID: 1, payload: p)
        XCTAssertEqual(f.invalidConfigurationOffset, 4)
        p[18] = 1
        XCTAssertThrowsError(try ControlV3.Frame(kind: .configure, requestID: 1, payload: p))
    }
    func testTypedMessagesRoundTrip() throws {
        let messages: [(ControlV3.Message, UInt32, ControlV3.Direction)] = [
            (.hello(profile: 64, required: 1, optional: 2, productVersion: 65536, mediaVersion: 65536), 0, .towardHost),
            (.ready(profile: 64, selected: 3, productVersion: 65536, productCaps: 3, mediaVersion: 65536, toolsAdmission: 0), 0, .towardController),
            (.configure(ControlV2Configure(machineProfile: 64), rtc: 123), 1, .towardHost),
            (.prepare(config: 1, release: [97]), 2, .towardHost),
            (.cancel(config: 1, preparation: 2, request: 2), 3, .towardHost),
            (.start(operation: 0, config: 1, preparation: 2), 4, .towardHost),
            (.stop(operation: 0, config: 1), 5, .towardHost),
            (.ack(kind: 4, status: 0, state: 0, config: 1, preparation: 2), 2, .towardController),
            (.toolsStatus(config: 1, preparation: 2, request: 2, phase: 1, failure: 0), 0, .towardController),
            (.error(code: 4, failedKind: 3, flags: 0, state: 0, aux0: 4, aux1: 0, detail: [111,107]), 1, .towardController)
        ]
        for (message, id, direction) in messages {
            let frame = try message.frame(requestID: id)
            let parsed = try ControlV3.parse(frame.encoded(), direction: direction)
            XCTAssertEqual(try parsed.message().frame(requestID: id), frame)
        }
        let hello = try messages[0].0.frame(requestID: 0)
        let ready = try messages[1].0.frame(requestID: 0)
        XCTAssertTrue(hello.validHelloNegotiation()); XCTAssertTrue(ready.validReady(for: hello))
        let event = try messages[8].0.frame(requestID: 0)
        XCTAssertTrue(event.matchesPreparation(config: 1, preparation: 2, request: 2))
        XCTAssertFalse(event.matchesPreparation(config: 1, preparation: 3, request: 2))
    }

    func testErrorIdentity() throws {
        func error(_ kind: UInt16, _ flags: UInt16) -> ControlV3.Message {
            .error(code: 4, failedKind: kind, flags: flags, state: 0, aux0: 0, aux1: 0, detail: [])
        }
        XCTAssertThrowsError(try error(2, 0).frame(requestID: 1))
        XCTAssertThrowsError(try error(6, 2).frame(requestID: 0))
        XCTAssertThrowsError(try error(0, 0).frame(requestID: 0))
        XCTAssertNoThrow(try error(0, 2).frame(requestID: 0))
        XCTAssertNoThrow(try error(1, 2).frame(requestID: 0))
        XCTAssertNoThrow(try error(6, 0).frame(requestID: 1))
    }

}
