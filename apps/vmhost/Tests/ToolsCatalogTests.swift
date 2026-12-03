import CryptoKit
import Darwin
import Foundation
import ODHostABI
import XCTest
@testable import od_vmhost

final class ToolsCatalogTests: XCTestCase {
    private func bytes(_ catalog: ToolsCatalog) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        var result = try encoder.encode(catalog)
        result.append(10)
        return result
    }
    private func parse(_ data: Data) throws -> ToolsCatalog {
        try ToolsCatalog.parse(data, pinnedDigest: Array(SHA256.hash(data: data)))
    }
    private func valid() -> ToolsCatalog {
        let hash = String(repeating: "a", count: 64)
        return ToolsCatalog(version: 1, release: "1.0", target: "windows-x64",
                            image: .init(path: "tools.raw", size: 1024 * 1024, sha256: hash),
                            files: ToolsCatalog.paths.map { .init(path: $0, sha256: hash) })
    }
    func testCanonicalCatalogAndDigest() throws {
        let data = try bytes(valid())
        XCTAssertEqual(try parse(data), valid())
        XCTAssertThrowsError(try ToolsCatalog.parse(data, pinnedDigest: [UInt8](repeating: 0, count: 32)))
        XCTAssertThrowsError(try parse(Data(repeating: 32, count: ToolsCatalog.maximumBytes + 1)))
    }
    func testRejectsMalformedDuplicateAndInvalidFields() throws {
        let data = try bytes(valid())
        let text = String(decoding: data, as: UTF8.self)
        for bad in ["{", text.replacingOccurrences(of: "\"version\":1", with: "\"version\":1,\"version\":1"),
                    text.replacingOccurrences(of: "windows-x64", with: "linux-x64"),
                    text.replacingOccurrences(of: "tools.raw", with: "../tools.raw"),
                    text.replacingOccurrences(of: "\"size\":1048576", with: "\"size\":0"),
                    text.replacingOccurrences(of: String(repeating: "a", count: 64), with: "bad")] {
            XCTAssertThrowsError(try parse(Data(bad.utf8)))
        }
    }
    func testProductionPolicyFailsClosed() {
        XCTAssertThrowsError(try ToolsCatalogTrust.production(release: "1.0")) { error in
            guard case ToolsCatalog.Failure.trustUnavailable = error else {
                return XCTFail("Unexpected error: \(error)")
            }
        }
    }
    func testImageSizeBoundaries() throws {
        let text = String(decoding: try bytes(valid()), as: UTF8.self)
        for size in [0, 512, 1_048_064, 134_218_240] {
            let data = Data(text.replacingOccurrences(of: "\"size\":1048576", with: "\"size\":\(size)").utf8)
            XCTAssertThrowsError(try parse(data)) { error in
                guard case ToolsCatalog.Failure.invalidImage = error else { return XCTFail("\(error)") }
            }
        }
        let maximum = Data(text.replacingOccurrences(of: "\"size\":1048576", with: "\"size\":134217728").utf8)
        XCTAssertNoThrow(try parse(maximum))
    }
    func testExactSelectedReleaseUsesAnchoredDirectory() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let selected = root.appendingPathComponent("1.0")
        try FileManager.default.createDirectory(at: selected, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: root.appendingPathComponent("other"), withIntermediateDirectories: true)
        let catalog = try bytes(valid())
        try catalog.write(to: selected.appendingPathComponent("catalog.json"))
        try Data([42]).write(to: selected.appendingPathComponent("tools.raw"))
        try catalog.write(to: root.appendingPathComponent("other/catalog.json"))
        let fd = open(root.path, O_RDONLY | O_DIRECTORY)
        XCTAssertGreaterThanOrEqual(fd, 0)
        defer { close(fd) }
        let pin = Array(SHA256.hash(data: catalog))
        let result = try ToolsBundleVerifier.testOpenSelected(toolsFD: fd, release: "1.0", pin: pin)
        XCTAssertEqual(result.catalog.release, "1.0")
        for selector in ["missing", "../1.0", "other"] {
            XCTAssertThrowsError(try ToolsBundleVerifier.testOpenSelected(toolsFD: fd, release: selector, pin: pin))
        }
        XCTAssertThrowsError(try ToolsBundleVerifier.testOpenSelected(toolsFD: fd, release: "other", pin: pin)) { error in
            guard case ToolsBundleVerifier.Failure.releaseUnavailable = error else { return XCTFail("\(error)") }
        }
        try FileManager.default.createSymbolicLink(atPath: root.appendingPathComponent("link").path, withDestinationPath: selected.path)
        XCTAssertThrowsError(try ToolsBundleVerifier.testOpenSelected(toolsFD: fd, release: "link", pin: pin))
        XCTAssertThrowsError(try ToolsBundleVerifier.testOpenSelected(toolsFD: fd, release: "1.0", pin: [UInt8](repeating: 0, count: 32)))
    }
    func testCatalogFileValidationAndIOFailure() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let directory = open(root.path, O_RDONLY | O_DIRECTORY)
        XCTAssertGreaterThanOrEqual(directory, 0)
        defer { close(directory) }
        func checkInvalid(_ fd: Int32) {
            XCTAssertThrowsError(try ToolsBundleVerifier.testReadCatalog(fd)) { error in
                guard case ToolsBundleVerifier.Failure.invalidCatalog = error else { return XCTFail("\(error)") }
                XCTAssertEqual(ControlV3Host.preparationFailureCode(error), 17)
            }
        }
        checkInvalid(directory)
        let path = root.appendingPathComponent("catalog.json")
        for size in [0, ToolsCatalog.maximumBytes + 1] {
            try Data(repeating: 0, count: size).write(to: path)
            let fd = open(path.path, O_RDONLY)
            XCTAssertGreaterThanOrEqual(fd, 0)
            checkInvalid(fd)
            close(fd)
        }
        XCTAssertThrowsError(try ToolsBundleVerifier.testReadCatalog(-1)) { error in
            guard case ToolsBundleVerifier.Failure.io = error else { return XCTFail("\(error)") }
            XCTAssertEqual(ControlV3Host.preparationFailureCode(error), 20)
        }
    }
    func testUnpinnedTestExecutableHasNoLoadedPin() {
        XCTAssertNil(ToolsCatalog.loadedPin())
    }
    func testLoadedImageParserRejectsDuplicateAndOutOfBoundsSections() {
        func image(sections: Int = 1, pinAddress: UInt64 = 384, commandSize: UInt32? = nil) -> [UInt8] {
            var result = [UInt8](repeating: 0, count: 512)
            func put<T: FixedWidthInteger>(_ value: T, _ offset: Int) {
                var little = value.littleEndian
                withUnsafeBytes(of: &little) { result.replaceSubrange(offset..<(offset + $0.count), with: $0) }
            }
            func name(_ value: String, _ offset: Int) {
                result.replaceSubrange(offset..<(offset + value.utf8.count), with: value.utf8)
            }
            let size = UInt32(72 + sections * 80)
            put(UInt32(0xfeedfacf), 0); put(UInt32(1), 16); put(size, 20)
            put(UInt32(0x19), 32); put(commandSize ?? size, 36); name("__TEXT", 40)
            put(UInt64(0), 56); put(UInt64(512), 64); put(UInt64(0), 72); put(UInt32(sections), 96)
            for index in 0..<sections {
                let offset = 104 + index * 80
                name("__od_catalog", offset); name("__TEXT", offset + 16)
                put(pinAddress, offset + 32); put(UInt64(32), offset + 40)
            }
            result.replaceSubrange(384..<416, with: (0..<32).map(UInt8.init))
            return result
        }
        func copy(_ input: [UInt8]) -> [UInt8]? {
            var output = [UInt8](repeating: 0, count: 32)
            let ok = input.withUnsafeBufferPointer { vmhost_copy_catalog_pin_from_image($0.baseAddress, $0.count, &output) }
            return ok == 1 ? output : nil
        }
        XCTAssertEqual(copy(image()), (0..<32).map(UInt8.init))
        XCTAssertNil(copy(image(sections: 2)))
        XCTAssertNil(copy(image(pinAddress: 500)))
        XCTAssertNil(copy(image(commandSize: 0)))
        XCTAssertNil(copy(Array(image().prefix(100))))
    }
}
