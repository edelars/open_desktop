import Foundation
import IOSurface
import XCTest
@testable import ODShared

final class IOSurfaceTransferProofTests: XCTestCase {
    func testAuthenticatedOptInReleaseAndSameSurface() throws {
        let key = Data(repeating: 4, count: 32), nonce = Data(repeating: 9, count: 32)
        let run = UUID().uuidString
        let service = IOSurfaceDirectService(capability: key, run: run, epoch: 1,
            deadline: DispatchTime.now().uptimeNanoseconds + 10_000_000_000, testSurface: true)
        let surface = try XCTUnwrap(IOSurface(properties: [.width: 64, .height: 64, .bytesPerElement: 4,
                                                          .bytesPerRow: 256, .pixelFormat: 0x42475241]))
        XCTAssertTrue(IOSurfaceTransferProof.fill(surface, value: 0x11))
        service.offerSurface([surface], generation: 1) { XCTAssertFalse($0) }
        var appNonce: Data?
        service.challenge(nonce) { appNonce = $0; XCTAssertNotNil($1) }
        let proof = try XCTUnwrap(IOSurfaceAuth.sign(capability: key, role: "helper", run: run, epoch: 1,
                                                     helperNonce: nonce, appNonce: try XCTUnwrap(appNonce)))
        service.authenticate(proof) { XCTAssertTrue($0) }
        service.offerSurface([surface], generation: 1) { XCTAssertTrue($0) }
        service.offerSurface([surface], generation: 2) { XCTAssertFalse($0) }
        service.releaseSurface { XCTAssertEqual($0.count, 1) }
        service.releaseSurface { XCTAssertTrue($0.isEmpty) }
        let different = try XCTUnwrap(IOSurface(properties: [.width: 64, .height: 64, .bytesPerElement: 4,
                                                            .bytesPerRow: 256, .pixelFormat: 0x42475241]))
        XCTAssertTrue(IOSurfaceTransferProof.fill(different, value: 0xa5))
        service.offerSurface([different], generation: 2) { XCTAssertFalse($0) }
        XCTAssertTrue(IOSurfaceTransferProof.fill(surface, value: 0xa5))
        service.offerSurface([surface], generation: 2) { XCTAssertTrue($0) }
        service.finishSurface { XCTAssertTrue($0) }
        service.finishSurface { XCTAssertFalse($0) }
        service.close()
        service.offerSurface([surface], generation: 1) { XCTAssertFalse($0) }
    }
}
