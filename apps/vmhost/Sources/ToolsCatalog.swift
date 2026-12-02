import CryptoKit
import Foundation
import ODHostABI

/// Bounded parsing of the exact canonical catalog emitted by the bundle builder.
/// This type authenticates nothing; callers must establish the pin's provenance.
struct ToolsCatalog: Codable, Equatable {
    struct Image: Codable, Equatable {
        let path: String
        let size: UInt64
        let sha256: String
    }
    struct Entry: Codable, Equatable {
        let path: String
        let sha256: String
    }
    let version: Int
    let release: String
    let target: String
    let image: Image
    let files: [Entry]

    static let maximumBytes = 16 * 1024
    static let paths = [
        "ODTOOLS/WINDOWS/X64/OpenDesktopClipboardBridge.exe",
        "ODTOOLS/WINDOWS/X64/OpenDesktopGuestAgent.exe",
        "ODTOOLS/WINDOWS/X64/install.ps1",
    ]
    enum Failure: Error { case invalid, pinMismatch, trustUnavailable }

    static func parse(_ bytes: Data, pinnedDigest: [UInt8]) throws -> ToolsCatalog {
        guard !bytes.isEmpty, bytes.count <= maximumBytes, pinnedDigest.count == 32 else { throw Failure.invalid }
        guard Array(SHA256.hash(data: bytes)) == pinnedDigest else { throw Failure.pinMismatch }
        let catalog = try JSONDecoder().decode(ToolsCatalog.self, from: bytes)
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        // Re-encoding enforces the builder's canonical representation, including no duplicate or unknown keys.
        var canonical = try encoder.encode(catalog)
        canonical.append(0x0a)
        guard canonical == bytes, catalog.version == 1, catalog.target == "windows-x64",
              !catalog.release.isEmpty, catalog.release.utf8.count <= 128,
              catalog.release != ".", catalog.release != "..",
              catalog.release.utf8.allSatisfy({ (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || [45, 46, 95].contains($0) }),
              catalog.image.path == "tools.raw", catalog.image.size > 0,
              catalog.image.size <= 128 * 1024 * 1024, catalog.image.size % 512 == 0,
              validHash(catalog.image.sha256), catalog.files.map(\.path) == paths,
              catalog.files.allSatisfy({ validHash($0.sha256) }) else { throw Failure.invalid }
        return catalog
    }

    private static func validHash(_ value: String) -> Bool {
        value.utf8.count == 64 && value.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) }
    }

    static func loadedPin() -> [UInt8]? {
        var bytes = [UInt8](repeating: 0, count: 32)
        return vmhost_copy_catalog_pin(&bytes) == 1 ? bytes : nil
    }
}

/// No production identity has been assigned. This factory deliberately cannot
/// accept a caller-supplied identity or return a trusted catalog.
enum ToolsCatalogTrust {
    static func production() throws -> Never { throw ToolsCatalog.Failure.trustUnavailable }
}
