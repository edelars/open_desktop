import Darwin
import Foundation
import XCTest
@testable import ODShared

// Unit tests of Shared/ControlV2.swift (S11-04): widths, offsets, limits and the fatal / value split of
// protocols/control/CONTROL_PROTOCOL_V2.md. No VMHost process; run with `swift test --filter ControlV2XCTests` from apps/.

final class ControlV2XCTests: XCTestCase {
    private func hex(_ bytes: [UInt8]) -> String { bytes.map { String(format: "%02x", $0) }.joined(separator: " ") }
    private func le<T: FixedWidthInteger>(_ value: T) -> [UInt8] {
        var value = value.littleEndian
        return Swift.withUnsafeBytes(of: &value) { Array($0) }
    }

    private func decodeAll(_ bytes: [UInt8], direction: ControlV2Direction = .towardHost) throws -> [ControlV2Frame] {
        var decoder = ControlV2Decoder(direction: direction)
        decoder.append(bytes)
        var frames: [ControlV2Frame] = []
        while let received = try decoder.nextFrame() { frames.append(received.frame) }
        return frames
    }

    /// Section 10: the example header bytes.
    func testHeaderBytesOfTheSpecificationExample() {
        XCTAssertEqual(hex(ControlV2Frame(kind: .hello, requestID: 0).encoded()),
                       "4f 44 43 50 02 00 01 00 00 00 00 00 00 00 00 00")
        XCTAssertEqual(hex(ControlV2Frame(response: .ready(profile: 2), requestID: 0).encoded()),
                       "4f 44 43 50 02 00 02 00 00 00 00 00 08 00 00 00 02 00 00 00 00 00 00 00")
        XCTAssertEqual(hex(ControlV2Frame(kind: .query, requestID: 5).encoded()),
                       "4f 44 43 50 02 00 0b 00 05 00 00 00 00 00 00 00")
    }

    func testConfigureRoundTripAndLength() throws {
        let configure = ControlV2Configure(
            machineProfile: 4, memoryMiB: 8192, vcpuCount: 1, displayScreens: 2, network: 1, audio: 0, clipboardSync: 1,
            bootMedia: 1,
            disks: [.init(source: 1, format: 1, writable: 1, name: Array("disk0.img".utf8)),
                    .init(source: 2, format: 1, writable: 0, name: [])],
            sharedFolders: [.init(readOnly: 1, guestName: Array("share".utf8))])
        let bytes = configure.encoded()
        XCTAssertEqual(bytes.count, 1588)
        XCTAssertEqual(try ControlV2Configure.parse(bytes), configure)
        XCTAssertNil(configure.validate())
        XCTAssertEqual(bytes[16], 2) // disk_count
        XCTAssertEqual(bytes[17], 1) // shared_folder_count
        XCTAssertEqual(bytes[20 + 3], 9) // name_len of slot 0
        XCTAssertEqual(bytes[1044 + 1], 5) // guest_name_len of folder slot 0
    }

    func testConfigureStructureViolationsAreFatal() throws {
        let good = ControlV2Configure(disks: [.init(name: Array("d".utf8))]).encoded()
        func mutated(_ change: (inout [UInt8]) -> Void) -> [UInt8] {
            var copy = good
            change(&copy)
            return copy
        }
        let broken: [[UInt8]] = [
            Array(good.dropLast()),
            mutated { $0[18] = 1 }, // reserved
            mutated { $0[16] = 5 }, // disk_count above 4
            mutated { $0[17] = 9 }, // shared_folder_count above 8
            mutated { $0[20 + 256 * 2] = 1 }, // unused disk slot is not zero
            mutated { $0[20 + 3] = 250 }, // name_len above 249
            mutated { $0[20 + 4 + 1] = 0x41 }, // the name tail is not zero
            mutated { $0[1044] = 1 }, // unused shared folder slot is not zero
        ]
        for payload in broken {
            XCTAssertThrowsError(try ControlV2Configure.parse(payload))
        }
    }

    func testConfigureValueViolationsAreErrorsWithOffsets() throws {
        func code(_ configure: ControlV2Configure) -> (ControlV2ErrorCode, UInt64)? {
            configure.validate().map { ($0.code, $0.aux0) }
        }
        XCTAssertNil(ControlV2Configure().validate())
        XCTAssertNil(ControlV2Configure(machineProfile: 4, displayScreens: 2).validate())
        XCTAssertNil(ControlV2Configure(machineProfile: 8, displayScreens: 1).validate())
        XCTAssertNil(ControlV2Configure(machineProfile: ControlV2Configure.stage10FirmwareOwnerTestProfile,
                                        displayScreens: 1).validate())
        let stage11Probe = ControlV2Configure(machineProfile: ControlV2Configure.stage11AgentProbeTestProfile,
                                              displayScreens: 1)
        XCTAssertTrue(code(stage11Probe)! == (.invalidConfig, 0), "profile 32 is closed by default")
        XCTAssertNil(stage11Probe.validate(allowStage11AgentProbe: true), "profile 32 is allowed only by explicit VMHost opt-in")
        XCTAssertTrue(code(ControlV2Configure(machineProfile: 2))! == (.invalidConfig, 0))
        XCTAssertTrue(code(ControlV2Configure(memoryMiB: 255))! == (.invalidConfig, 4))
        XCTAssertTrue(code(ControlV2Configure(memoryMiB: 65_537))! == (.invalidConfig, 4))
        XCTAssertNil(code(ControlV2Configure(memoryMiB: 65_536)))
        XCTAssertTrue(code(ControlV2Configure(vcpuCount: 2))! == (.invalidConfig, 8))
        XCTAssertTrue(code(ControlV2Configure(machineProfile: 1, displayScreens: 2))! == (.invalidConfig, 10))
        XCTAssertTrue(code(ControlV2Configure(machineProfile: 4, displayScreens: 1))! == (.invalidConfig, 10))
        XCTAssertTrue(code(ControlV2Configure(machineProfile: 8, displayScreens: 2))! == (.invalidConfig, 10))
        XCTAssertTrue(code(ControlV2Configure(network: 2))! == (.invalidConfig, 12))
        XCTAssertTrue(code(ControlV2Configure(bootMedia: 2))! == (.invalidConfig, 15))
        // Disk slots: names are `invalid_name` at the offset of the name field, the rest `invalid_config`.
        for name in ["a/b", ".", "..", "", "a\u{1}b", "a\u{7f}"] {
            XCTAssertTrue(code(ControlV2Configure(disks: [.init(name: Array(name.utf8))]))! == (.invalidName, 24), name)
        }
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(name: [0xff, 0xfe])]))! == (.invalidName, 24))
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(source: 3, name: Array("d".utf8))]))! == (.invalidConfig, 20))
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(format: 2, name: Array("d".utf8))]))! == (.invalidConfig, 21))
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(writable: 2, name: Array("d".utf8))]))! == (.invalidConfig, 22))
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(source: 2, name: Array("d".utf8))]))! == (.invalidConfig, 23))
        XCTAssertTrue(code(ControlV2Configure(disks: [.init(name: Array("d".utf8)), .init(name: Array("d".utf8))]))!
            == (.invalidConfig, 20 + 256 + 4))
        // Shared folders: guest_name rules.
        for name in ["", "a/b", "a\\b", "a:b", "a\u{0}b"] {
            XCTAssertTrue(code(ControlV2Configure(sharedFolders: [.init(guestName: Array(name.utf8))]))! == (.invalidConfig, 1048), name)
        }
        XCTAssertTrue(code(ControlV2Configure(sharedFolders: [.init(guestName: [0xc0, 0x80])]))! == (.invalidConfig, 1048))
        for (left, right) in [("Data", "data"), ("é", "e\u{0301}"), ("Straße", "STRASSE"), ("Σ", "ς")] {
            let duplicate = ControlV2Configure(sharedFolders: [
                .init(guestName: Array(left.utf8)), .init(guestName: Array(right.utf8)),
            ])
            XCTAssertEqual(code(duplicate)?.0, .invalidConfig, "\(left) and \(right)")
            XCTAssertEqual(code(duplicate)?.1, 1116, "the second slot reports its guest_name field offset")
        }
        let distinctGuestNames = ControlV2Configure(sharedFolders: [
            .init(guestName: Array("I".utf8)), .init(guestName: Array("ı".utf8)),
        ])
        XCTAssertNil(distinctGuestNames.validate(), "default folding preserves dotless-i distinction")
        XCTAssertEqual(distinctGuestNames.sharedFolders.map(\.guestName), [Array("I".utf8), Array("ı".utf8)])
        let decomposed = ControlV2Configure(sharedFolders: [.init(guestName: Array("e\u{0301}".utf8))])
        XCTAssertNil(decomposed.validate())
        XCTAssertEqual(try ControlV2Configure.parse(decomposed.encoded()).sharedFolders[0].guestName, Array("e\u{0301}".utf8),
                       "wire bytes are not normalized")
        // The error of the field with the smaller offset wins.
        XCTAssertTrue(code(ControlV2Configure(memoryMiB: 1, disks: [.init(name: Array("a/b".utf8))]))! == (.invalidConfig, 4))
    }

    func testDecoderHandlesPartialReadsByteByByte() throws {
        var oversizedClipboard: [UInt8] = []
        oversizedClipboard.append(contentsOf: le(UInt32(1)))
        oversizedClipboard.append(contentsOf: le(UInt32(65_512)))
        oversizedClipboard.append(contentsOf: [UInt8](repeating: 7, count: 65_512))
        let frames = [ControlV2Frame(kind: .hello, requestID: 0), ControlV2Frame(request: .pause(reason: 1), requestID: 1),
                      ControlV2Frame(kind: .setClipboard, requestID: 2, payload: oversizedClipboard)]
        var decoder = ControlV2Decoder()
        var seen: [ControlV2Frame] = []
        for byte in frames.flatMap({ $0.encoded() }) {
            decoder.append([byte])
            while let received = try decoder.nextFrame() { seen.append(received.frame) }
        }
        XCTAssertEqual(seen, frames)
        XCTAssertEqual(decoder.bufferedPartialBytes, 0)
        XCTAssertNoThrow(try decoder.endOfStream())
    }

    func testDecoderRejectsBrokenHeaders() {
        func header(magic: [UInt8] = ControlV2.magic, version: UInt16 = 2, kind: UInt16, length: UInt32) -> [UInt8] {
            var bytes = magic
            bytes += [UInt8(version & 0xff), UInt8(version >> 8), UInt8(kind & 0xff), UInt8(kind >> 8), 1, 0, 0, 0]
            bytes += [UInt8(length & 0xff), UInt8((length >> 8) & 0xff), UInt8((length >> 16) & 0xff), 0]
            return bytes
        }
        let cases: [([UInt8], ControlV2FatalError)] = [
            (header(magic: Array("ODFT".utf8), kind: 11, length: 0), .badMagic),
            (header(version: 1, kind: 11, length: 0), .badVersion(1)),
            (header(version: 3, kind: 11, length: 0), .badVersion(3)),
            (header(kind: 16, length: 0), .unknownKind(16)),
            (header(kind: 15, length: 1), .badPayloadLength(kind: 15, length: 1)), // FINISH_INSTALL has no payload
            (header(kind: 14, length: 15), .badPayloadLength(kind: 14, length: 15)), // PREPARE_INSTALL: the 16-byte header
            (header(kind: 72, length: 24), .wrongDirection(72)), // INSTALL_PHASE is a VMHost event
            (header(kind: 64, length: 12), .wrongDirection(64)),
            (header(kind: 11, length: 1), .badPayloadLength(kind: 11, length: 1)),
            (header(kind: 3, length: 1587), .badPayloadLength(kind: 3, length: 1587)),
            (header(kind: 12, length: 65_521), .badPayloadLength(kind: 12, length: 65_521)),
            (header(kind: 5, length: 15), .badPayloadLength(kind: 5, length: 15)),
            (header(kind: 5, length: 16 + 250), .badPayloadLength(kind: 5, length: 266)),
        ]
        for (bytes, expected) in cases {
            var decoder = ControlV2Decoder()
            decoder.append(bytes)
            XCTAssertThrowsError(try decoder.nextFrame()) { XCTAssertEqual($0 as? ControlV2FatalError, expected) }
        }
        // A frame that is complete before the broken one is still delivered.
        var decoder = ControlV2Decoder()
        decoder.append(ControlV2Frame(kind: .query, requestID: 1).encoded() + header(kind: 99, length: 0))
        XCTAssertEqual(try decoder.nextFrame()?.frame.kind, .query)
        XCTAssertThrowsError(try decoder.nextFrame())
        // EOF in the middle of a frame.
        var truncated = ControlV2Decoder()
        truncated.append(Array(ControlV2Frame(kind: .query, requestID: 1).encoded().prefix(10)))
        XCTAssertNil(try truncated.nextFrame())
        XCTAssertThrowsError(try truncated.endOfStream()) { XCTAssertEqual($0 as? ControlV2FatalError, .truncated) }
    }

    func testFileTransferExtensionWireValidation() throws {
        var attach = ControlV2Attach(role: .dropFile)
        XCTAssertEqual(try ControlV2Attach.parse(attach.encoded()), attach)
        attach.fileStatusEvents = true
        XCTAssertEqual(try ControlV2Attach.parse(attach.encoded()), attach)
        var bad = attach.encoded(); bad[4] = 2
        XCTAssertThrowsError(try ControlV2Attach.parse(bad))
        bad = ControlV2Attach(role: .bootMedia).encoded(); bad[4] = 1
        XCTAssertThrowsError(try ControlV2Attach.parse(bad))
        let cancel = ControlV2Frame(request: .cancelFileTransfer(attachID: 9), requestID: 10)
        XCTAssertEqual(try ControlV2Request.parse(cancel), .cancelFileTransfer(attachID: 9))
        let status = ControlV2FileTransferStatus(attachID: 9, status: 16, completed: 5, total: 5, name: "a.txt")
        let frame = ControlV2Frame(response: .fileTransferStatus(status), requestID: 0)
        XCTAssertEqual(frame.payload.count, 33)
        XCTAssertEqual(try ControlV2Response.parse(frame), .fileTransferStatus(status))
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(response: .fileTransferStatus(status), requestID: 1)))
        var badStatus = status; badStatus.name = "../unsafe"
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(response: .fileTransferStatus(badStatus), requestID: 0)))
        badStatus = status; badStatus.guestStatus = 1
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(response: .fileTransferStatus(badStatus), requestID: 0)))
        let malformed = [
            ControlV2FileTransferStatus(attachID: 9, status: 2, total: 16 * 1024 * 1024 + 1),
            ControlV2FileTransferStatus(attachID: 9, status: 1, total: 1),
            ControlV2FileTransferStatus(attachID: 9, status: 17, total: 1),
            ControlV2FileTransferStatus(attachID: 9, status: 3, completed: 1, total: 2),
            ControlV2FileTransferStatus(attachID: 9, status: 16, completed: 1, total: 2, name: "x"),
            ControlV2FileTransferStatus(attachID: 9, status: 18),
            ControlV2FileTransferStatus(attachID: 9, status: 19),
        ]
        for value in malformed {
            XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(response: .fileTransferStatus(value), requestID: 0)))
        }
    }

    private func openDevNull() -> Int32 { Darwin.open("/dev/null", O_RDONLY) }

    private func isOpen(_ descriptor: Int32) -> Bool { fcntl(descriptor, F_GETFD) >= 0 }

    func testDescriptorOnlyWithTheFirstByteOfAttachResource() throws {
        let attach = ControlV2Frame(request: .attachResource(ControlV2Attach(role: .dropFile)), requestID: 1).encoded()
        // The descriptor arrives with the first bytes of ATTACH_RESOURCE, the rest later.
        var decoder = ControlV2Decoder()
        let descriptor = openDevNull()
        decoder.append(Array(attach.prefix(10)), descriptor: descriptor)
        XCTAssertNil(try decoder.nextFrame())
        decoder.append(Array(attach.dropFirst(10)))
        let received = try decoder.nextFrame()
        XCTAssertEqual(received?.descriptor, descriptor)
        Darwin.close(descriptor)

        // A descriptor with another kind is closed and fatal.
        var other = ControlV2Decoder()
        let second = openDevNull()
        other.append(ControlV2Frame(kind: .query, requestID: 1).encoded(), descriptor: second)
        XCTAssertThrowsError(try other.nextFrame())
        XCTAssertFalse(isOpen(second))

        // ATTACH_RESOURCE without a descriptor is fatal.
        var bare = ControlV2Decoder()
        bare.append(attach)
        XCTAssertThrowsError(try bare.nextFrame())

        // A descriptor in a read that does not start a frame is closed and fatal.
        var middle = ControlV2Decoder()
        middle.append(Array(attach.prefix(5)))
        let third = openDevNull()
        middle.append(Array(attach.dropFirst(5)), descriptor: third)
        XCTAssertThrowsError(try middle.nextFrame())
        XCTAssertFalse(isOpen(third))
    }

    func testRequestsRoundTrip() throws {
        let requests: [ControlV2Request] = [
            .hello, .configure(ControlV2Configure()), .attachResource(ControlV2Attach(role: .disk, index: 3)),
            .prepareDisk(ControlV2PrepareDisk(capacityBytes: 1 << 30, name: Array("d.img".utf8))),
            .start(operationID: 0), .pause(reason: 2), .resume(reason: 3), .stop(operationID: 9), .shutdown(operationID: 0),
            .query, .setClipboard(ControlV2Clipboard(generation: 1, text: [1, 2, 3])), .reservedStage9(.checkpoint),
        ]
        for (index, request) in requests.enumerated() {
            let frame = ControlV2Frame(request: request, requestID: UInt32(index))
            if case .attachResource = request {
                XCTAssertEqual(try ControlV2Request.parse(frame), request) // the descriptor rules are covered above
                continue
            }
            let decoded = try decodeAll(frame.encoded())
            XCTAssertEqual(decoded, [frame])
            XCTAssertEqual(try ControlV2Request.parse(decoded[0]), request)
        }
        XCTAssertThrowsError(try ControlV2Request.parse(ControlV2Frame(kind: .pause, requestID: 1, payload: [1, 0, 0, 0, 1, 0, 0, 0])))
        XCTAssertThrowsError(try ControlV2Request.parse(ControlV2Frame(kind: .prepareDisk, requestID: 1,
                                                                       payload: [UInt8](repeating: 0, count: 16) + [0x41])))
    }

    func testPrepareDiskValidation() {
        XCTAssertNil(ControlV2PrepareDisk(capacityBytes: 4096, name: Array("d".utf8)).validate())
        XCTAssertTrue(ControlV2PrepareDisk(format: 2, capacityBytes: 4096, name: Array("d".utf8)).validate()
            == ControlV2ValueError(.invalidArgument, aux0: 0, detail: "format"))
        XCTAssertEqual(ControlV2PrepareDisk(capacityBytes: 0, name: Array("d".utf8)).validate()?.aux0, 8)
        XCTAssertEqual(ControlV2PrepareDisk(capacityBytes: 1, name: Array("a/b".utf8)).validate()?.code, .invalidName)
    }

    func testResponsesRoundTripAndErrorDetail() throws {
        let responses: [ControlV2Response] = [
            .ready(profile: 2), .ack(ControlV2Ack(ackedKind: 6, flags: 1, state: 2)),
            .state(ControlV2StateReport(state: 3, flags: 3, lastReason: 1)),
            .stateChanged(from: 1, to: 2, reason: 1), .progress(requestKind: 5, completed: 10, total: 20),
            .stats(ControlV2Stats(state: 2, pollCount: 52, framesPublished: 1, rssBytes: 4096)),
            .error(ControlV2ErrorReport(code: .busy, failedKind: 0, flags: 2, state: 1, aux0: 1, aux1: 2, detail: "busy")),
        ]
        for response in responses {
            let frame = ControlV2Frame(response: response, requestID: 7)
            let decoded = try decodeAll(frame.encoded(), direction: .towardController)
            XCTAssertEqual(try ControlV2Response.parse(decoded[0]), response)
        }
        XCTAssertEqual(ControlV2Frame(response: .stats(ControlV2Stats(state: 2, pollCount: 0, framesPublished: 0, rssBytes: 0)),
                                      requestID: 0).encoded().count, 16 + 32)
        // The detail is cut on a character boundary (section 2): 255 ASCII bytes and one 2-byte character.
        let long = String(repeating: "a", count: 255) + "é"
        let detail = ControlV2ErrorReport.truncatedDetail(long)
        XCTAssertEqual(detail.count, 255)
        XCTAssertNotNil(String(bytes: detail, encoding: .utf8))
        // A code that is not in the table is read, not rejected (section 6.7).
        let unknown = ControlV2ErrorReport(code: 999, failedKind: 6, state: 1)
        XCTAssertEqual(try ControlV2Response.parse(ControlV2Frame(response: .error(unknown), requestID: 1)), .error(unknown))
        // READY with another profile and a non-zero reserved are violations.
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(kind: .ready, requestID: 0, payload: [3, 0, 0, 0, 0, 0, 0, 0])))
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(kind: .ready, requestID: 0, payload: [2, 0, 0, 0, 1, 0, 0, 0])))

        let capabilities = ControlV2Frame(response: .agentCapabilities(0x09), requestID: 0)
        XCTAssertEqual(try ControlV2Response.parse(capabilities), .agentCapabilities(0x09))
        XCTAssertThrowsError(try ControlV2Response.parse(
            ControlV2Frame(kind: .agentCapabilities, requestID: 0, payload: [1, 0, 0, 0, 1, 0, 0, 0])))
    }

    /// A frame made by hand with a payload of the wrong length is an error of `parse`, not a trap; an unknown ACK code is an error.
    func testParseChecksLengthAndAckCode() {
        for kind in [ControlV2Kind.hello, .query, .start, .pause, .configure, .attachResource, .prepareDisk, .stop] {
            XCTAssertThrowsError(try ControlV2Request.parse(ControlV2Frame(kind: kind, requestID: 1, payload: [1, 2, 3])), "\(kind)")
        }
        XCTAssertThrowsError(try ControlV2Request.parse(ControlV2Frame(kind: .start, requestID: 1, payload: [UInt8](repeating: 0, count: 9))))
        for kind in [ControlV2Kind.ready, .ack, .state, .stateChanged, .progress, .stats, .error] {
            XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(kind: kind, requestID: 0, payload: [])), "\(kind)")
            XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(kind: kind, requestID: 0, payload: [UInt8](repeating: 0, count: 5))))
        }
        // ACK: code 0 and 1 are known, 2 is not.
        func ack(code: UInt8) -> ControlV2Frame {
            ControlV2Frame(kind: .ack, requestID: 1, payload: [code, 0, 0, 0, 6, 0, 0, 0, 2, 0, 0, 0])
        }
        XCTAssertNoThrow(try ControlV2Response.parse(ack(code: 0)))
        XCTAssertNoThrow(try ControlV2Response.parse(ack(code: 1)))
        XCTAssertThrowsError(try ControlV2Response.parse(ack(code: 2)))
    }

    // MARK: profile 128 (INSTALL_MESSAGES.md)

    /// INSTALL_MESSAGES section 2: the example frame, byte for byte (name `od8`, password `pw`, Request ID 9).
    func testPrepareInstallFrameIsTheExampleOfTheSpecification() throws {
        let request = ControlV2PrepareInstall(user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "pw"))
        var frame = request.encodedFrame(requestID: 9)
        XCTAssertEqual(hex(frame),
                       "4f 44 43 50 02 00 0e 00 09 00 00 00 15 00 00 00"
                       + " 00 00 00 00 03 00 02 00 00 00 00 00 00 00 00 00 6f 64 38 70 77")
        XCTAssertEqual(frame.count, 16 + 21)
        var decoder = ControlV2Decoder(direction: .towardHost)
        decoder.append(frame)
        let received = try XCTUnwrap(try decoder.nextFrame())
        XCTAssertEqual(received.frame.kind, .prepareInstall)
        let parsed = try ControlV2PrepareInstall.parse(received.frame.payload)
        XCTAssertEqual(parsed.user, Array("od8".utf8))
        XCTAssertEqual(parsed.password.withBytes { Array($0) }, Array("pw".utf8))
        XCTAssertNil(parsed.validate())
        // The buffer of the frame is zeroed after the write.
        wipeControlBytes(&frame)
        XCTAssertTrue(frame.isEmpty)
    }

    func testPrepareInstallStructureViolationsAreFatalAndValueViolationsAreErrors() throws {
        func payload(user: [UInt8] = Array("od8".utf8), password: [UInt8] = Array("pw".utf8), flags: UInt16 = 0, edition: UInt16 = 0,
                     reserved5: UInt8 = 0, userLength: UInt8? = nil, passwordLength: UInt16? = nil, reserved8: UInt8 = 0) -> [UInt8] {
            var bytes = le(flags) + le(edition) + [userLength ?? UInt8(user.count), reserved5] + le(passwordLength ?? UInt16(password.count))
            bytes += [reserved8] + [UInt8](repeating: 0, count: 7)
            return bytes + user + password
        }
        // Fatal: length mismatch, zero counts, password above 508 bytes, reserved bytes.
        for bad in [payload(userLength: 4), payload(user: [], userLength: 0), payload(password: [], passwordLength: 0),
                    payload(password: [UInt8](repeating: 0x61, count: 509)), payload(reserved5: 1), payload(reserved8: 1)] {
            XCTAssertThrowsError(try ControlV2PrepareInstall.parse(bad)) { XCTAssertTrue($0 is ControlV2FatalError, "\($0)") }
        }
        // Values: the first violation answers invalid_argument with the offset of the field.
        func value(_ bytes: [UInt8]) throws -> ControlV2ValueError? { try ControlV2PrepareInstall.parse(bytes).validate() }
        XCTAssertEqual(try value(payload(flags: 4))?.aux0, 0)
        XCTAssertEqual(try value(payload(edition: 2))?.aux0, 2)
        let tooLong = try value(payload(user: [UInt8](repeating: 0x61, count: 21)))
        XCTAssertEqual(tooLong?.code, .invalidArgument)
        XCTAssertEqual(tooLong?.aux0, 4)
        XCTAssertEqual(try value(payload(user: Array("bad name".utf8)))?.aux0, 16)
        XCTAssertEqual(try value(payload(user: Array("Administrator".utf8)))?.aux0, 16)
        XCTAssertEqual(try value(payload(user: Array("wdagUTILITYaccount".utf8)))?.aux0, 16)
        XCTAssertEqual(try value(payload(password: Array("a\nb".utf8)))?.aux0, 19)
        XCTAssertEqual(try value(payload(password: [0x61, 0xFF]))?.aux0, 19)
        XCTAssertNil(try value(payload(user: Array("A-z_09".utf8), password: Array("пароль ✓".utf8))))
        // 127 characters pass, 128 do not (the byte limit 508 is 127 four-byte characters).
        XCTAssertNil(try value(payload(password: Array(String(repeating: "😀", count: 127).utf8))))
        XCTAssertEqual(try value(payload(password: Array(String(repeating: "a", count: 128).utf8)))?.aux0, 19)
    }

    /// The manual mode (PLAN-INPUT.md C): `flags` bit 0, `edition_index` 0; names of length 0 only with the bit.
    /// Contract 3: `flags` bit 1 `discard_target`; the other bits stay reserved.
    func testPrepareInstallDiscardTargetBit() throws {
        XCTAssertEqual(ControlV2PrepareInstall.flagDiscardTarget, 2)
        let unattended = ControlV2PrepareInstall(user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "pw"))
        XCTAssertFalse(unattended.discardTarget)
        let confirmed = unattended.confirmingDiscard()
        XCTAssertEqual(confirmed.flags, 2)
        XCTAssertTrue(confirmed.discardTarget)
        XCTAssertEqual(confirmed.mode, .unattended)
        XCTAssertNil(confirmed.validate())
        let manual = ControlV2PrepareInstall.manualWithoutAccount().confirmingDiscard()
        XCTAssertEqual(manual.flags, 3)
        XCTAssertEqual(manual.mode, .manual)
        XCTAssertNil(manual.validate())
        // The bit survives the wire.
        let frame = manual.encodedFrame(requestID: 1)
        XCTAssertEqual(try ControlV2PrepareInstall.parse(Array(frame[16...])).flags, 3)
        // Bit 2 and above are still `invalid_argument`, aux0 0.
        var bad = ControlV2PrepareInstall.manualWithoutAccount()
        bad.flags = 1 | 4
        XCTAssertEqual(bad.validate()?.code, .invalidArgument)
        XCTAssertEqual(bad.validate()?.aux0, 0)
    }

    func testManualPrepareInstallWireForms() throws {
        XCTAssertEqual(InstallMode.default, .manual)
        XCTAssertEqual(ManualAccount.default, .local)
        // No account (variants V0/V1): a bare 16-byte header with bit 0.
        let none = ControlV2PrepareInstall.manualWithoutAccount()
        XCTAssertEqual(none.mode, .manual)
        XCTAssertNil(none.validate())
        let frame = none.encodedFrame(requestID: 3)
        XCTAssertEqual(hex(frame), "4f 44 43 50 02 00 0e 00 03 00 00 00 10 00 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00")
        let parsed = try ControlV2PrepareInstall.parse(Array(frame[16...]))
        XCTAssertEqual(parsed.mode, .manual)
        XCTAssertEqual(parsed.user, [])
        // Local account (variant V2): the name and the password by the usual rules, with bit 0.
        let local = ControlV2PrepareInstall.manual(user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "pw"))
        XCTAssertNil(local.validate())
        var bytes = local.encodedFrame(requestID: 4)
        XCTAssertEqual(hex(Array(bytes[16..<32])), "01 00 00 00 03 00 02 00 00 00 00 00 00 00 00 00")
        let reparsed = try ControlV2PrepareInstall.parse(Array(bytes[16...]))
        XCTAssertEqual(reparsed.mode, .manual)
        XCTAssertEqual(reparsed.user, Array("od8".utf8))
        XCTAssertEqual(reparsed.password.withBytes { Array($0) }, Array("pw".utf8))
        wipeControlBytes(&bytes)
        // A bad name or password in the manual mode is still a value error; an edition other than 0 too.
        XCTAssertEqual(ControlV2PrepareInstall.manual(user: Array("a b".utf8), password: ControlV2Secret.utf8(of: "pw")).validate()?.aux0, 16)
        XCTAssertEqual(ControlV2PrepareInstall(flags: 1, editionIndex: 2, user: [], password: ControlV2Secret(bytes: [])).validate()?.aux0, 2)
        // Other flag bits stay reserved.
        XCTAssertEqual(ControlV2PrepareInstall(flags: 4, user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "pw")).validate()?.aux0, 0)
        // Unattended: bit 0 clear, an empty name is a fatal structure error, as before.
        XCTAssertEqual(ControlV2PrepareInstall(user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "pw")).mode, .unattended)
        XCTAssertThrowsError(try ControlV2PrepareInstall.parse([UInt8](repeating: 0, count: 16)))
        // With the bit, a name without a password (or the reverse) is a value error (invalid_argument, aux0 4), not a fatal one: the host
        // answers an ERROR and stays alive; both lengths are zero, or neither.
        var half = [UInt8](repeating: 0, count: 16); half[0] = 1; half[4] = 3; half += Array("od8".utf8)
        let halfParsed = try ControlV2PrepareInstall.parse(half)
        XCTAssertEqual(halfParsed.validate()?.aux0, 4)
        var halfReverse = [UInt8](repeating: 0, count: 16); halfReverse[0] = 1; halfReverse[6] = 2; halfReverse += Array("pw".utf8)
        XCTAssertEqual(try ControlV2PrepareInstall.parse(halfReverse).validate()?.aux0, 4)
    }

    func testFinishInstallFrameAndInstallPhaseManualFlag() throws {
        XCTAssertEqual(ControlV2Kind.finishInstall.rawValue, 15)
        XCTAssertTrue(ControlV2Kind.finishInstall.isRequest)
        XCTAssertEqual(hex(ControlV2FinishInstall.encodedFrame(requestID: 7)), "4f 44 43 50 02 00 0f 00 07 00 00 00 00 00 00 00")
        XCTAssertEqual(try decodeAll(ControlV2FinishInstall.encodedFrame(requestID: 7), direction: .towardHost).first?.kind, .finishInstall)
        // A payload on FINISH_INSTALL is a structure violation.
        var withPayload = ControlV2FinishInstall.encodedFrame(requestID: 7)
        withPayload[12] = 1; withPayload.append(0)
        XCTAssertThrowsError(try decodeAll(withPayload, direction: .towardHost))
        let manual = ControlV2InstallPhase(.installing, attempt: 1, restarts: 2, flags: ControlV2InstallPhase.flagManual | ControlV2InstallPhase.flagSnapshot)
        XCTAssertTrue(try ControlV2InstallPhase.parse(manual.encoded()).isManual)
        XCTAssertEqual(ControlV2InstallPhase.flagManual, 4)
        XCTAssertEqual(ControlV2ErrorCode.installIncomplete.rawValue, 31)
        XCTAssertEqual(ControlV2ErrorCode.installIncomplete.wireName, "install_incomplete")
    }

    func testInstallCredentialRules() {
        XCTAssertNil(InstallCredentialRules.userProblem("od8"))
        XCTAssertEqual(InstallCredentialRules.userProblem(""), .empty)
        XCTAssertEqual(InstallCredentialRules.userProblem(String(repeating: "a", count: 21)), .tooLong)
        XCTAssertEqual(InstallCredentialRules.userProblem("имя"), .badCharacter)
        XCTAssertEqual(InstallCredentialRules.userProblem("a b"), .badCharacter)
        for name in ["administrator", "GUEST", "DefaultAccount", "WDAGUtilityAccount"] {
            XCTAssertEqual(InstallCredentialRules.userProblem(name), .reservedName, name)
        }
        XCTAssertEqual(InstallCredentialRules.passwordProblem(""), .empty)
        XCTAssertEqual(InstallCredentialRules.passwordProblem("a\rb"), .controlCharacter)
        XCTAssertEqual(InstallCredentialRules.passwordProblem("a\u{85}b"), .controlCharacter)
        XCTAssertEqual(InstallCredentialRules.passwordProblem("a\u{FFFF}b"), .notXMLCharacter)
        XCTAssertEqual(InstallCredentialRules.passwordProblem(String(repeating: "x", count: 128)), .tooLong)
        XCTAssertNil(InstallCredentialRules.passwordProblem(String(repeating: "x", count: 127)))
    }

    func testSecretIsZeroedAndHasNoDescription() {
        let secret = ControlV2Secret.utf8(of: "hunter2")
        XCTAssertEqual(secret.count, 7)
        XCTAssertFalse(secret.isWiped)
        secret.wipe()
        XCTAssertTrue(secret.isWiped)
        XCTAssertEqual(secret.count, 0)
        XCTAssertEqual(secret.withBytes { Array($0) }, [])
        let request = ControlV2PrepareInstall(user: Array("od8".utf8), password: ControlV2Secret.utf8(of: "hunter2"))
        XCTAssertFalse(String(describing: request).contains("hunter2"))
        XCTAssertFalse(String(reflecting: request).contains("hunter2"))
        XCTAssertFalse(dumpString(request).contains("hunter2"))
    }

    private func dumpString(_ value: Any) -> String {
        var text = ""
        dump(value, to: &text)
        return text
    }

    func testInstallPhaseEventRoundTripAndRules() throws {
        let preparing = ControlV2InstallPhase(.preparing, step: 2, attempt: 1)
        let frame = ControlV2Frame(response: .installPhase(preparing), requestID: 9)
        XCTAssertEqual(hex(frame.encoded()),
                       "4f 44 43 50 02 00 48 00 09 00 00 00 18 00 00 00 01 00 00 00 02 00 00 00 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00")
        XCTAssertEqual(try decodeAll(frame.encoded(), direction: .towardController).first.map { try ControlV2Response.parse($0) }, .installPhase(preparing))
        let failed = ControlV2InstallPhase(.failed, attempt: 2, restarts: 3, reason: .hostStop, flags: ControlV2InstallPhase.flagSnapshot)
        XCTAssertEqual(try ControlV2InstallPhase.parse(failed.encoded()), failed)
        XCTAssertEqual(failed.failureReason?.code, "host_stop")
        let done = ControlV2InstallPhase(.completed, attempt: 1, restarts: 1, flags: ControlV2InstallPhase.flagTestSource)
        XCTAssertTrue(try ControlV2InstallPhase.parse(done.encoded()).isTestSource)
        // The rules of the sender (section 3): each is a violation.
        let bad: [ControlV2InstallPhase] = [
            ControlV2InstallPhase(phase: 6, attempt: 1), ControlV2InstallPhase(phase: 1, step: 0, attempt: 1),
            ControlV2InstallPhase(phase: 1, step: 7, attempt: 1), ControlV2InstallPhase(.prepared, step: 1, attempt: 1),
            ControlV2InstallPhase(.absent, attempt: 1), ControlV2InstallPhase(.prepared, attempt: 0),
            ControlV2InstallPhase(.prepared, attempt: 1, restarts: 1), ControlV2InstallPhase(phase: 5, attempt: 1, reason: 3),
            ControlV2InstallPhase(.failed, attempt: 1), ControlV2InstallPhase(phase: 3, attempt: 1, reason: 8),
            ControlV2InstallPhase(.installing, attempt: 1, flags: ControlV2InstallPhase.flagTestSource),
            ControlV2InstallPhase(.installing, attempt: 1, flags: 8),
        ]
        for value in bad { XCTAssertThrowsError(try ControlV2InstallPhase.parse(value.encoded()), "\(value)") }
        XCTAssertThrowsError(try ControlV2Response.parse(ControlV2Frame(kind: .installPhase, requestID: 0, payload: [0, 0, 0])))
        // INSTALL_PHASE is the VMHost's: a VMHost reading it is a direction violation.
        XCTAssertThrowsError(try decodeAll(frame.encoded(), direction: .towardHost))
    }

    func testProfile128ConfigureRules() {
        func windows(_ edit: (inout ControlV2Configure) -> Void = { _ in }) -> ControlV2Configure {
            var value = ControlV2Configure(machineProfile: 128, memoryMiB: 4096, vcpuCount: 2, displayScreens: 1, bootMedia: 1,
                                           disks: [.init(source: 1, format: 1, writable: 1, name: Array("system.raw".utf8))])
            edit(&value)
            return value
        }
        let dataDisk = ControlV2Configure.Disk(source: 1, format: 1, writable: 1, name: Array("data-one.raw".utf8))
        XCTAssertNil(windows { $0.disks.append(dataDisk) }.validate(allowWindowsX64: true))
        XCTAssertNotNil(windows { $0.disks[0].name = Array("data-one.raw".utf8) }.validate(allowWindowsX64: true))
        XCTAssertNotNil(windows { $0.disks += [dataDisk, dataDisk] }.validate(allowWindowsX64: true))
        XCTAssertNotNil(windows { $0.disks.append(.init(source: 2, format: 1, writable: 1, name: [])) }.validate(allowWindowsX64: true))
        XCTAssertNotNil(windows { $0.disks.append(.init(source: 1, format: 1, writable: 0, name: Array("data-one.raw".utf8))) }.validate(allowWindowsX64: true))
        XCTAssertNil(windows().validate(allowWindowsX64: true))
        XCTAssertNil(windows { $0.vcpuCount = 4 }.validate(allowWindowsX64: true))
        // The VMHost does not accept the profile until slice 6: without the flag it is an unknown profile (offset 0).
        XCTAssertEqual(windows().validate()?.aux0, 0)
        XCTAssertEqual(windows { $0.memoryMiB = 4095 }.validate(allowWindowsX64: true)?.aux0, 4)
        XCTAssertEqual(windows { $0.vcpuCount = 1 }.validate(allowWindowsX64: true)?.aux0, 8)
        XCTAssertEqual(windows { $0.vcpuCount = 3 }.validate(allowWindowsX64: true)?.aux0, 8)
        XCTAssertEqual(windows { $0.displayScreens = 2 }.validate(allowWindowsX64: true)?.aux0, 10)
        XCTAssertNil(windows { $0.network = 1 }.validate(allowWindowsX64: true))
        XCTAssertEqual(windows { $0.network = 2 }.validate(allowWindowsX64: true)?.aux0, 12)
        XCTAssertEqual(windows { $0.audio = 1 }.validate(allowWindowsX64: true)?.aux0, 13)
        XCTAssertEqual(windows { $0.clipboardSync = 1 }.validate(allowWindowsX64: true)?.aux0, 14)
        XCTAssertEqual(windows { $0.disks = [] }.validate(allowWindowsX64: true)?.aux0, 16)
        XCTAssertEqual(windows { $0.sharedFolders = [.init(guestName: Array("x".utf8))] }.validate(allowWindowsX64: true)?.aux0, 17)
        XCTAssertEqual(windows { $0.disks[0].writable = 0 }.validate(allowWindowsX64: true)?.aux0, 22)
        XCTAssertNil(windows { $0.bootMedia = 0 }.validate(allowWindowsX64: true))
        XCTAssertEqual(windows { $0.bootMedia = 2 }.validate(allowWindowsX64: true)?.aux0, 15)
    }

    func testNewErrorCodesAndKinds() {
        XCTAssertEqual(ControlV2ErrorCode.allCases.map(\.rawValue), Array(1...31))
        XCTAssertEqual([27, 28, 29, 30, 31].compactMap { ControlV2ErrorCode(rawValue: $0)?.wireName },
                       ["media_invalid", "install_exists", "install_failed", "install_not_prepared", "install_incomplete"])
        XCTAssertEqual(ControlV2Kind.prepareInstall.rawValue, 14)
        XCTAssertEqual(ControlV2Kind.installPhase.rawValue, 72)
        XCTAssertTrue(ControlV2Kind.prepareInstall.isRequest)
        XCTAssertFalse(ControlV2Kind.installPhase.isRequest)
        // PROGRESS of PREPARE_INSTALL keeps its layout: request_kind = 14.
        let progress = ControlV2Frame(response: .progress(requestKind: 14, completed: 5, total: 9), requestID: 9)
        XCTAssertEqual(try ControlV2Response.parse(progress), .progress(requestKind: 14, completed: 5, total: 9))
        XCTAssertEqual(ControlV2Configure.windowsX64Profile, 128)
    }
}
