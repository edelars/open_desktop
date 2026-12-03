import Darwin
import Foundation
import Security

/// The only value returned by the verifier owns the catalog bytes it parsed.
/// Construction is confined to this file; an IPC client cannot provide a pin.
final class AuthenticatedToolsCatalog {
    let catalog: ToolsCatalog
    private let bytes: Data

    let rawFD: Int32
    fileprivate init(catalog: ToolsCatalog, bytes: Data, rawFD: Int32) {
        self.catalog = catalog
        self.bytes = bytes
        self.rawFD = rawFD
    }
    deinit { close(rawFD) }
}

/// Production remains closed until the owner's identity and bundle mutation
/// policy are reviewed and pinned in this source. No input can configure them.
enum ToolsCatalogTrust {
    static func production(release: String) throws -> AuthenticatedToolsCatalog {
        throw ToolsCatalog.Failure.trustUnavailable
    }
}

// This implementation is intentionally unreachable from production until a
// fixed owner identity and the concurrent bundle mutation policy are resolved.
// In particular, callers cannot provide code requirements or a catalog digest.
enum ToolsBundleVerifier {
    enum Failure: Error { case security(OSStatus), layout, io, invalidCatalog, releaseUnavailable }

    private static func requirement(_ source: String) throws -> SecRequirement {
        var value: SecRequirement?
        let status = SecRequirementCreateWithString(source as CFString, SecCSFlags(), &value)
        guard status == errSecSuccess, let value else { throw Failure.security(status) }
        return value
    }

    private static func openDirectory(_ parent: Int32, _ name: String) throws -> Int32 {
        let fd = openat(parent, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard fd >= 0 else { throw Failure.io }
        return fd
    }

    /// Open each absolute-path component without following symlinks.
    private static func openAbsoluteDirectory(_ path: String) throws -> Int32 {
        guard path.hasPrefix("/") else { throw Failure.layout }
        var fd = open("/", O_RDONLY | O_DIRECTORY | O_CLOEXEC)
        guard fd >= 0 else { throw Failure.io }
        do {
            for component in path.split(separator: "/") {
                guard component != ".", component != ".." else { throw Failure.layout }
                let next = try openDirectory(fd, String(component))
                close(fd)
                fd = next
            }
            return fd
        } catch {
            close(fd)
            throw error
        }
    }

    private static func readCatalog(_ fd: Int32) throws -> Data {
        var info = stat()
        guard fstat(fd, &info) == 0 else { throw Failure.io }
        guard (info.st_mode & S_IFMT) == S_IFREG,
              info.st_size > 0, info.st_size <= ToolsCatalog.maximumBytes else { throw Failure.invalidCatalog }
        var bytes = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        while true {
            let count = read(fd, &buffer, buffer.count)
            if count < 0 {
                if errno == EINTR { continue }
                throw Failure.io
            }
            if count == 0 { break }
            guard bytes.count + count <= ToolsCatalog.maximumBytes else { throw Failure.invalidCatalog }
            bytes.append(contentsOf: buffer.prefix(count))
        }
        return bytes
    }

    // Requirements must eventually be source-pinned Developer ID requirements;
    // this private function is not an injection point for product callers.
    private static func verify(release: String, helperRequirement: String, appRequirement: String?) throws -> AuthenticatedToolsCatalog {
        let helperPolicy = try requirement(helperRequirement)
        var current: SecCode?
        var status = SecCodeCopySelf(SecCSFlags(), &current)
        guard status == errSecSuccess, let current else { throw Failure.security(status) }
        status = SecCodeCheckValidity(current, SecCSFlags(), helperPolicy)
        guard status == errSecSuccess else { throw Failure.security(status) }
        guard let pin = ToolsCatalog.loadedPin() else { throw ToolsCatalog.Failure.trustUnavailable }
        var staticHelper: SecStaticCode?
        status = SecCodeCopyStaticCode(current, SecCSFlags(), &staticHelper)
        guard status == errSecSuccess, let staticHelper else { throw Failure.security(status) }
        var codeURL: CFURL?
        status = SecCodeCopyPath(staticHelper, SecCSFlags(), &codeURL)
        guard status == errSecSuccess, let codeURL else { throw Failure.security(status) }
        let path = (codeURL as URL).path
        let suffix = "/Contents/Helpers/od-vmhost"
        guard path.hasSuffix(suffix) else { throw Failure.layout }
        let appPath = String(path.dropLast(suffix.count))
        guard !appPath.isEmpty else { throw Failure.layout }
        let appFD = try openAbsoluteDirectory(appPath)
        defer { close(appFD) }
        let contentsFD = try openDirectory(appFD, "Contents")
        defer { close(contentsFD) }
        // Path-based static validation is only an optional refusal filter. It
        // does not authenticate the directory held by appFD under replacement.
        if let appRequirement {
            let appPolicy = try requirement(appRequirement)
            var app: SecStaticCode?
            status = SecStaticCodeCreateWithPath(URL(fileURLWithPath: appPath) as CFURL, SecCSFlags(), &app)
            guard status == errSecSuccess, let app else { throw Failure.security(status) }
            let strict = SecCSFlags(rawValue: kSecCSStrictValidate | kSecCSCheckAllArchitectures)
            status = SecStaticCodeCheckValidity(app, strict, appPolicy)
            guard status == errSecSuccess else { throw Failure.security(status) }
        }
        let resourcesFD = try openDirectory(contentsFD, "Resources")
        defer { close(resourcesFD) }
        let toolsFD = try openDirectory(resourcesFD, "GuestTools")
        defer { close(toolsFD) }
        return try openSelected(toolsFD: toolsFD, release: release, pin: pin)
    }

    private static func openSelected(toolsFD: Int32, release: String, pin: [UInt8]) throws -> AuthenticatedToolsCatalog {
        guard ToolsCatalog.validRelease(release) else { throw Failure.releaseUnavailable }
        let releaseFD = openat(toolsFD, release, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        guard releaseFD >= 0 else {
            if errno == ENOENT { throw Failure.releaseUnavailable }
            throw Failure.io
        }
        defer { close(releaseFD) }
        let catalogFD = openat(releaseFD, "catalog.json", O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        guard catalogFD >= 0 else { throw Failure.io }
        defer { close(catalogFD) }
        let bytes = try readCatalog(catalogFD)
        let catalog = try ToolsCatalog.parse(bytes, pinnedDigest: pin)
        guard catalog.release == release else { throw Failure.releaseUnavailable }
        let rawFD = openat(releaseFD, catalog.image.path, O_RDONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK)
        guard rawFD >= 0 else { throw Failure.io }
        return AuthenticatedToolsCatalog(catalog: catalog, bytes: bytes, rawFD: rawFD)
    }

    #if DEBUG
    static func testReadCatalog(_ fd: Int32) throws -> Data { try readCatalog(fd) }
    static func testOpenSelected(toolsFD: Int32, release: String, pin: [UInt8]) throws -> AuthenticatedToolsCatalog {
        try openSelected(toolsFD: toolsFD, release: release, pin: pin)
    }
    #endif
}
