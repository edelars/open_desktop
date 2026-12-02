import Darwin
import Foundation
import XCTest
@testable import od_vmhost

final class FileDropSourceTests: XCTestCase {
    private func fixture(_ name: String, bytes: [UInt8] = []) throws -> (URL, Int32) {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: directory) }
        let url = directory.appendingPathComponent(name)
        try Data(bytes).write(to: url)
        let fd = open(url.path, O_RDONLY)
        XCTAssertGreaterThanOrEqual(fd, 0)
        return (url, fd)
    }

    private func field<T>(_ value: AgentService.PreparedFileTransfer, _ name: String, as: T.Type) throws -> T {
        try XCTUnwrap(Mirror(reflecting: value).children.first { $0.label == name }?.value as? T)
    }

    private func assertClosed(_ fd: Int32, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(fcntl(fd, F_GETFD), -1, file: file, line: line)
        XCTAssertEqual(errno, EBADF, file: file, line: line)
    }

    func testSnapshotUsesOffsetZeroAndClosesDescriptor() throws {
        let bytes = (0..<100_000).map { UInt8(($0 / 17 + $0 % 251) % 256) }
        let (_, fd) = try fixture("pattern.bin", bytes: bytes)
        XCTAssertEqual(lseek(fd, 77, SEEK_SET), 77)
        let result = try FileDropSource.prepare(adopting: fd, requestID: 5)
        assertClosed(fd)
        XCTAssertEqual(try field(result, "bytes", as: [UInt8].self), bytes)
        XCTAssertEqual(try field(result, "nameBytes", as: [UInt8].self), Array("pattern.bin".utf8))
        XCTAssertEqual(try field(result, "crc", as: UInt32.self), AgentCRC32.checksum(bytes))
    }

    func testRejectsWritableAndDirectoryDescriptorsAndClosesThem() throws {
        let (url, fd) = try fixture("file")
        close(fd)
        let writable = open(url.path, O_RDWR)
        XCTAssertThrowsError(try FileDropSource.prepare(adopting: writable, requestID: 1)) { XCTAssertEqual($0 as? FileDropSource.PreparationError, .notReadOnly) }
        assertClosed(writable)
        let directory = open(url.deletingLastPathComponent().path, O_RDONLY)
        XCTAssertThrowsError(try FileDropSource.prepare(adopting: directory, requestID: 1)) { XCTAssertEqual($0 as? FileDropSource.PreparationError, .notRegularFile) }
        assertClosed(directory)
    }

    func testRejectsOversizedSparseFileAndClosesDescriptor() throws {
        let (url, fd) = try fixture("large")
        close(fd)
        XCTAssertEqual(truncate(url.path, 16_777_217), 0)
        let source = open(url.path, O_RDONLY)
        XCTAssertThrowsError(try FileDropSource.prepare(adopting: source, requestID: 1)) { XCTAssertEqual($0 as? FileDropSource.PreparationError, .tooLarge) }
        assertClosed(source)
    }

    func testInvalidNameFallsBackAndPathHintRequiresBoundedUTF8() throws {
        let (_, fd) = try fixture("bad:name")
        let result = try FileDropSource.prepare(adopting: fd, requestID: 123)
        assertClosed(fd)
        XCTAssertEqual(try field(result, "nameBytes", as: [UInt8].self), Array("Dropped File 123".utf8))
        XCTAssertNil(FileDropSource.nameHint([47, -1, 0]))
        XCTAssertNil(FileDropSource.nameHint([47, 97]))
        XCTAssertEqual(FileDropSource.nameHint([47, 97, 0, -1]), "a")
    }
}
