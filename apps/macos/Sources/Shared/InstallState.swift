import Darwin
import Foundation

// `install/state.json`, schemas 1 and 2 (docs/decisions/ADR-0034-windows-install-from-iso-route.md, "install/state.json"). READ ONLY:
// the file belongs to VMHost and the child `windows-install`; the application and `odctl` never write it. The reader is exactly as strict as
// the writer (the `od-install` crate): a file with an unknown or a repeated key, a wrong type or a value outside its rule is `unreadable`, and a
// `schema_version` above 2 is `newer`. Schema 2 is the manual mode: it has no `edition`, no `nonce` and no `failed` phase. The shared examples
// are `protocols/control/fixtures/install_state/` (`valid-*.json` read, `invalid-*.json` do not).
//
// The file has four phases. "Interrupted" is `failed` with the code `host_stop` or `runner_exited`; and a file in `installing` while the lock
// of the bundle is free (the owner is dead) reads as `failed` / `runner_exited` (`InstallStateReader.effective`).

public struct InstallState: Equatable {
    public enum Phase: String, CaseIterable, Equatable {
        case prepared, installing, completed, failed

        public var wire: InstallPhase {
            switch self {
            case .prepared: return .prepared
            case .installing: return .installing
            case .completed: return .completed
            case .failed: return .failed
            }
        }
    }

    public enum CompletionSource: String, Equatable {
        case payloadMarker = "payload_marker"
        case com1Marker = "com1_marker"
        /// Schema 2, manual mode: the user finished the installation (`FINISH_INSTALL`).
        case user
    }

    public struct Failure: Equatable {
        public var code: String
        public var message: String

        public init(code: String, message: String) {
            self.code = code
            self.message = message
        }

        public var reason: InstallFailureReason? { InstallFailureReason(code: code) }
    }

    public var phase: Phase
    /// Schema 2 `mode`; a schema 1 file is always `unattended`.
    public var mode: InstallMode
    /// The number of the attempt, 1 or more (it grows with every `PREPARE_INSTALL`).
    public var attempt: Int
    public var isoSizeBytes: UInt64
    public var isoSHA256: String
    public var editionIndex: Int
    public var editionName: String
    /// Guest resets inside the current attempt.
    public var restarts: Int
    public var completionSource: CompletionSource?
    public var failure: Failure?
    /// Seconds since the Unix epoch.
    public var updatedAt: UInt64

    public init(
        phase: Phase, mode: InstallMode = .unattended, attempt: Int = 1, isoSizeBytes: UInt64 = 0, isoSHA256: String = String(repeating: "0", count: 64),
        editionIndex: Int = 1, editionName: String = "Windows 11 Pro", restarts: Int = 0, completionSource: CompletionSource? = nil,
        failure: Failure? = nil, updatedAt: UInt64 = 0
    ) {
        self.phase = phase
        self.mode = mode
        self.attempt = attempt
        self.isoSizeBytes = isoSizeBytes
        self.isoSHA256 = isoSHA256
        self.editionIndex = editionIndex
        self.editionName = editionName
        self.restarts = restarts
        self.completionSource = completionSource
        self.failure = failure
        self.updatedAt = updatedAt
    }
}

public enum InstallStateRead: Equatable {
    /// No `install/state.json` (a bundle that is not being installed, or an installed one after the cleanup).
    case absent
    case state(InstallState)
    /// `schema_version` is above 2: the installation is newer than this application.
    case newer
    /// The file is not readable under the strict rules; the text names the first violation.
    case unreadable(String)

    public var state: InstallState? {
        if case .state(let value) = self { return value }
        return nil
    }
}

public enum InstallStateReader {
    public static let relativePath = "install/state.json"
    public static let maxFileBytes = 64 * 1024
    static let knownKeys: Set<String> = [
        "schema_version", "phase", "attempt", "nonce", "iso", "edition", "restarts", "completion", "failure", "updated_at", "mode",
    ]
    /// The writer's limit of guest resets in one run of an installation.
    static let maxRestarts = 32
    static let failureCodes: Set<String> = [
        "host_stop", "runner_exited", "stop_not_shutdown", "budget_exhausted", "reset_limit_exhausted", "marker_invalid",
    ]

    /// Reads `<bundle>/install/state.json` without following a link. Never writes.
    public static func read(bundle: URL) -> InstallStateRead {
        let path = bundle.appendingPathComponent(relativePath).path
        let fd = Darwin.open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW)
        guard fd >= 0 else {
            if errno == ENOENT || errno == ENOTDIR { return .absent }
            return .unreadable("cannot be opened (errno \(errno))")
        }
        defer { Darwin.close(fd) }
        var info = stat()
        guard fstat(fd, &info) == 0, (info.st_mode & S_IFMT) == S_IFREG else { return .unreadable("is not a regular file") }
        guard info.st_size <= off_t(maxFileBytes) else { return .unreadable("is larger than 64 KiB") }
        var bytes = [UInt8]()
        var chunk = [UInt8](repeating: 0, count: 8_192)
        while bytes.count <= maxFileBytes {
            let count = chunk.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
            if count < 0 {
                if errno == EINTR { continue }
                return .unreadable("cannot be read (errno \(errno))")
            }
            if count == 0 { break }
            bytes.append(contentsOf: chunk[..<count])
        }
        guard bytes.count <= maxFileBytes else { return .unreadable("is larger than 64 KiB") }
        return parse(Data(bytes))
    }

    public static func parse(_ data: Data) -> InstallStateRead {
        guard let object = try? JSONSerialization.jsonObject(with: data, options: []), let root = object as? [String: Any] else {
            return .unreadable("is not a JSON object")
        }
        func bad(_ field: String, _ rule: String) -> InstallStateRead { .unreadable("\(field) \(rule)") }
        if let repeated = repeatedKey(in: data) { return .unreadable("\(repeated) is a repeated key") }
        guard let versionValue = root["schema_version"] else { return bad("schema_version", "is missing") }
        guard let version = PlistType.integer(versionValue) else { return bad("schema_version", "is not an integer") }
        if version > 2 { return .newer }
        guard version >= 1 else { return bad("schema_version", "is below 1") }
        // Schema 1 has no `mode` (always unattended); schema 2 has it, and `nonce` only in the unattended mode.
        let allowed = version == 1 ? knownKeys.subtracting(["mode"]) : knownKeys
        if let unknown = root.keys.sorted().first(where: { !allowed.contains($0) }) { return bad(unknown, "is an unknown key") }
        var mode = InstallMode.unattended
        if version == 2 {
            guard let modeValue = root["mode"], let modeText = PlistType.string(modeValue), let value = InstallMode(rawValue: modeText) else {
                return bad("mode", "is missing or not manual or unattended")
            }
            mode = value
        }

        guard let phaseValue = root["phase"], let phaseText = PlistType.string(phaseValue), let phase = InstallState.Phase(rawValue: phaseText) else {
            return bad("phase", "is missing or not one of prepared, installing, completed, failed")
        }
        guard let attemptValue = root["attempt"], let attempt = PlistType.integer(attemptValue), attempt >= 1, attempt <= Int(UInt32.max) else {
            return bad("attempt", "is missing, below 1 or above 4294967295")
        }
        if mode == .manual {
            if root["nonce"] != nil { return bad("nonce", "is not allowed in the manual mode") }
            if phase == .failed { return bad("phase", "failed does not exist in the manual mode") }
        } else {
            guard let nonceValue = root["nonce"], let nonce = PlistType.string(nonceValue), isLowerHex(nonce, length: 32) else {
                return bad("nonce", "is not 32 lower-case hex digits")
            }
            _ = nonce // validated and dropped: it is the key of the attempt and is never shown
        }
        guard let isoValue = root["iso"], let iso = PlistType.dictionary(isoValue), Set(iso.keys) == ["size_bytes", "sha256"],
              let sizeValue = iso["size_bytes"], let size = PlistType.integer(sizeValue), size >= 0,
              let shaValue = iso["sha256"], let sha = PlistType.string(shaValue), isLowerHex(sha, length: 64) else {
            return bad("iso", "must be {size_bytes, sha256}")
        }
        // The edition is the choice of the automatic mode; in the manual mode the user chooses in Setup and the key does not exist. Its name may be
        // empty (a WIM without a name), has no control characters and is at most 256 bytes.
        var index = 0
        var name = ""
        if let editionValue = root["edition"] {
            if mode == .manual { return bad("edition", "is not allowed in the manual mode") }
            guard let edition = PlistType.dictionary(editionValue), Set(edition.keys) == ["index", "name"],
                  let indexValue = edition["index"], let parsedIndex = PlistType.integer(indexValue), (1...99).contains(parsedIndex),
                  let nameValue = edition["name"], let parsedName = PlistType.string(nameValue),
                  parsedName.utf8.count <= 256, !hasControlCharacter(parsedName) else {
                return bad("edition", "must be {index 1...99, name of at most 256 bytes without control characters}")
            }
            index = parsedIndex
            name = parsedName
        } else if mode == .unattended {
            return bad("edition", "is missing")
        }
        guard let restartsValue = root["restarts"], let restarts = PlistType.integer(restartsValue), (0...maxRestarts).contains(restarts) else {
            return bad("restarts", "is missing or outside 0...32")
        }
        if phase == .prepared, restarts != 0 { return bad("restarts", "is not 0 in prepared") }
        guard let updatedValue = root["updated_at"], let updated = PlistType.integer(updatedValue), updated >= 0 else {
            return bad("updated_at", "is missing or negative")
        }
        var completion: InstallState.CompletionSource?
        if let value = root["completion"] {
            guard phase == .completed else { return bad("completion", "is only allowed in completed") }
            guard let dictionary = PlistType.dictionary(value), Set(dictionary.keys) == ["source"],
                  let sourceValue = dictionary["source"], let text = PlistType.string(sourceValue),
                  let source = InstallState.CompletionSource(rawValue: text) else {
                return bad("completion", "must be {source: payload_marker, com1_marker or user}")
            }
            // `user` is the end of a manual installation; the markers belong to the unattended one.
            guard (source == .user) == (mode == .manual) else { return bad("completion", "source does not fit the mode") }
            completion = source
        } else if phase == .completed {
            return bad("completion", "is missing in completed")
        }
        var failure: InstallState.Failure?
        if let value = root["failure"] {
            guard phase == .failed else { return bad("failure", "is only allowed in failed") }
            guard let dictionary = PlistType.dictionary(value), Set(dictionary.keys) == ["code", "message"],
                  let codeValue = dictionary["code"], let code = PlistType.string(codeValue), failureCodes.contains(code),
                  let messageValue = dictionary["message"], let message = PlistType.string(messageValue),
                  message.utf8.count <= 512, !hasControlCharacter(message) else {
                return bad("failure", "must be {code, message} with a known code and a message of at most 512 bytes without control characters")
            }
            failure = InstallState.Failure(code: code, message: message)
        } else if phase == .failed {
            return bad("failure", "is missing in failed")
        }
        return .state(InstallState(
            phase: phase, mode: mode, attempt: attempt, isoSizeBytes: UInt64(size), isoSHA256: sha, editionIndex: index, editionName: name,
            restarts: restarts, completionSource: completion, failure: failure, updatedAt: UInt64(updated)))
    }

    /// The reader's rule of the contract: `installing` while the lock of the bundle is free (the owner is gone) is `failed` /
    /// `runner_exited`. `lockFree` comes from `BundleWriterLock.probeFailure(bundle:) == nil`.
    public static func effective(_ state: InstallState, lockFree: Bool) -> InstallState {
        // A manual installation is resumable: a dead owner is not a failure (INSTALL_MESSAGES.md, manual mode).
        guard state.phase == .installing, lockFree, state.mode == .unattended else { return state }
        var result = state
        result.phase = .failed
        result.failure = InstallState.Failure(code: "runner_exited", message: "The installation process is gone.")
        return result
    }

    /// Read and apply the rule above with a probe of the real lock.
    public static func readEffective(bundle: URL) -> InstallStateRead {
        let result = read(bundle: bundle)
        guard case .state(let state) = result else { return result }
        return .state(effective(state, lockFree: BundleWriterLock.probeFailure(bundle: bundle) == nil))
    }

    private static func hasControlCharacter(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || (0x7F...0x9F).contains($0.value) }
    }

    /// The first key that appears twice in one object, or nil. `JSONSerialization` keeps the last of two equal keys, the writer's parser refuses
    /// the file, so the reader has to look at the text itself. Strings are compared after their escapes are decoded; a document that this scan
    /// cannot follow is left to the parser (nil).
    static func repeatedKey(in data: Data) -> String? {
        let bytes = [UInt8](data)
        var position = 0
        func skipSpace() { while position < bytes.count, [0x20, 0x09, 0x0A, 0x0D].contains(bytes[position]) { position += 1 } }
        func string() -> String? {
            guard position < bytes.count, bytes[position] == 0x22 else { return nil }
            let start = position
            position += 1
            while position < bytes.count {
                if bytes[position] == 0x5C { position += 2; continue }
                if bytes[position] == 0x22 {
                    position += 1
                    return (try? JSONSerialization.jsonObject(with: Data(bytes[start..<position]), options: .fragmentsAllowed)) as? String
                }
                position += 1
            }
            return nil
        }
        var found: String?
        func value(depth: Int) -> Bool {
            guard depth < 16 else { return false }
            skipSpace()
            guard position < bytes.count else { return false }
            switch bytes[position] {
            case 0x7B:
                position += 1
                var keys = Set<String>()
                skipSpace()
                if position < bytes.count, bytes[position] == 0x7D { position += 1; return true }
                while true {
                    skipSpace()
                    guard let key = string() else { return false }
                    if !keys.insert(key).inserted, found == nil { found = key }
                    skipSpace()
                    guard position < bytes.count, bytes[position] == 0x3A else { return false }
                    position += 1
                    guard value(depth: depth + 1) else { return false }
                    skipSpace()
                    guard position < bytes.count else { return false }
                    if bytes[position] == 0x2C { position += 1; continue }
                    if bytes[position] == 0x7D { position += 1; return true }
                    return false
                }
            case 0x5B:
                position += 1
                skipSpace()
                if position < bytes.count, bytes[position] == 0x5D { position += 1; return true }
                while true {
                    guard value(depth: depth + 1) else { return false }
                    skipSpace()
                    guard position < bytes.count else { return false }
                    if bytes[position] == 0x2C { position += 1; continue }
                    if bytes[position] == 0x5D { position += 1; return true }
                    return false
                }
            case 0x22:
                return string() != nil
            default:
                while position < bytes.count, ![0x2C, 0x7D, 0x5D, 0x20, 0x09, 0x0A, 0x0D].contains(bytes[position]) { position += 1 }
                return true
            }
        }
        _ = value(depth: 0)
        return found
    }

    private static func isLowerHex(_ text: String, length: Int) -> Bool {
        let bytes = Array(text.utf8)
        return bytes.count == length && bytes.allSatisfy { (0x30...0x39).contains($0) || (0x61...0x66).contains($0) }
    }
}
