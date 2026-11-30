import Foundation
import XCTest
@testable import ODShared

final class IOSurfaceAuthTests: XCTestCase {
    private let capability = Data(repeating: 0x42, count: 32)
    private let helperNonce = Data(repeating: 0x19, count: 32)
    private let appNonce = Data(repeating: 0x27, count: 32)
    private let run = "d34db33f-4a21-49d9-9111-218e3a4def00"

    func testMACBindsRoleRunEpochNoncesAndCapability() throws {
        let mac = try XCTUnwrap(IOSurfaceAuth.sign(capability: capability, role: "app", run: run, epoch: 1,
                                                   helperNonce: helperNonce, appNonce: appNonce))
        func valid(_ key: Data, _ role: String, _ id: String, _ epoch: UInt64, _ h: Data, _ a: Data) -> Bool {
            IOSurfaceAuth.verify(mac, capability: key, role: role, run: id, epoch: epoch, helperNonce: h, appNonce: a)
        }
        XCTAssertTrue(valid(capability, "app", run, 1, helperNonce, appNonce))
        XCTAssertFalse(valid(capability, "helper", run, 1, helperNonce, appNonce))
        XCTAssertFalse(valid(capability, "app", UUID().uuidString, 1, helperNonce, appNonce))
        XCTAssertFalse(valid(capability, "app", run, 2, helperNonce, appNonce))
        XCTAssertFalse(valid(Data(repeating: 3, count: 32), "app", run, 1, helperNonce, appNonce))
        XCTAssertFalse(valid(capability, "app", run, 1, appNonce, helperNonce))
    }

    func testTrustedMetadataRequiresAllFields() {
        let peer = IOSurfacePeerIdentity(pid: 101, euid: 501, asid: 88, cdhash: Data(repeating: 1, count: 20))
        XCTAssertTrue(peer.matches(pid: 101, euid: 501, asid: 88))
        XCTAssertFalse(peer.matches(pid: 102, euid: 501, asid: 88))
        XCTAssertFalse(peer.matches(pid: 101, euid: 502, asid: 88))
        XCTAssertFalse(peer.matches(pid: 101, euid: 501, asid: 89))
    }

    func testAuthenticationOneShotAndRevocation() throws {
        let service = IOSurfaceDirectService(capability: capability, run: run, epoch: 1,
                                             deadline: DispatchTime.now().uptimeNanoseconds + 5_000_000_000)
        var receivedNonce: Data?, receivedMAC: Data?
        service.challenge(helperNonce) { receivedNonce = $0; receivedMAC = $1 }
        let appNonce = try XCTUnwrap(receivedNonce), appMAC = try XCTUnwrap(receivedMAC)
        XCTAssertTrue(IOSurfaceAuth.verify(appMAC, capability: capability, role: "app", run: run, epoch: 1,
                                           helperNonce: helperNonce, appNonce: appNonce))
        let proof = try XCTUnwrap(IOSurfaceAuth.sign(capability: capability, role: "helper", run: run, epoch: 1,
                                                    helperNonce: helperNonce, appNonce: appNonce))
        var accepted = false
        service.authenticate(proof) { accepted = $0 }
        XCTAssertTrue(accepted)
        service.authenticate(proof) { accepted = $0 }
        XCTAssertFalse(accepted)
        service.ping { accepted = $0 }
        XCTAssertTrue(accepted)
        service.close()
        service.ping { accepted = $0 }
        XCTAssertFalse(accepted)
        service.challenge(helperNonce) { XCTAssertNil($0); XCTAssertNil($1) }
    }
}
