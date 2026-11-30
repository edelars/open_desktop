import CryptoKit
import Darwin
import Foundation
import Security

/// Bootstrap peer identity comes from the operating system or signed bundle,
/// not from a message supplied by the remote peer.
public struct IOSurfacePeerIdentity: Codable, Equatable {
    public let pid: Int32
    public let euid: UInt32
    public let asid: Int32
    public let cdhash: Data
    public init(pid: Int32, euid: UInt32, asid: Int32, cdhash: Data) {
        self.pid = pid; self.euid = euid; self.asid = asid; self.cdhash = cdhash
    }
    public func matches(_ connection: NSXPCConnection) -> Bool {
        matches(pid: connection.processIdentifier, euid: connection.effectiveUserIdentifier,
                asid: connection.auditSessionIdentifier)
    }
    public func matches(pid: Int32, euid: UInt32, asid: Int32) -> Bool {
        self.pid == pid && self.euid == euid && self.asid == asid
    }
}

public enum IOSurfaceIdentity {
    /// Clears the owned Data storage; framework-internal temporary copies are outside this guarantee.
    public static func erase(_ data: inout Data) {
        data.withUnsafeMutableBytes { bytes in
            if let base = bytes.baseAddress { _ = memset_s(base, bytes.count, 0, bytes.count) }
        }
    }
    public static func cdhash(path: String) -> Data? {
        var code: SecStaticCode?
        guard SecStaticCodeCreateWithPath(URL(fileURLWithPath: path) as CFURL, SecCSFlags(), &code) == errSecSuccess,
              let code else { return nil }
        var info: CFDictionary?
        guard SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
              let dict = info as? [String: Any], let hash = dict[kSecCodeInfoUnique as String] as? Data,
              hash.count == 20 else { return nil }
        return hash
    }
    public static func requirement(cdhash: Data) -> String? {
        guard cdhash.count == 20 else { return nil }
        let hex = cdhash.map { String(format: "%02x", $0) }.joined()
        let value = "cdhash H\"\(hex)\""
        var requirement: SecRequirement?
        guard SecRequirementCreateWithString(value as CFString, SecCSFlags(), &requirement) == errSecSuccess else { return nil }
        return value
    }
    public static func pin(_ connection: NSXPCConnection, cdhash: Data) -> Bool {
        guard let requirement = requirement(cdhash: cdhash) else { return false }
        connection.setCodeSigningRequirement(requirement)
        return true
    }
    public static func sessionID() -> Int32? {
        var info = auditinfo_addr()
        guard getaudit_addr(&info, Int32(MemoryLayout<auditinfo_addr>.size)) == 0 else { return nil }
        return info.ai_asid
    }
    public static func random(_ count: Int) -> Data? {
        var bytes = Data(count: count)
        let result = bytes.withUnsafeMutableBytes { SecRandomCopyBytes(kSecRandomDefault, count, $0.baseAddress!) }
        return result == errSecSuccess ? bytes : nil
    }
}

/// HMAC transcript is length-delimited: role and both nonces cannot be swapped.
public enum IOSurfaceAuth {
    public static func transcript(role: String, run: String, epoch: UInt64, helperNonce: Data, appNonce: Data) -> Data? {
        guard ["app", "helper"].contains(role), let uuid = UUID(uuidString: run), epoch > 0,
              helperNonce.count == 32, appNonce.count == 32 else { return nil }
        var epochBE = epoch.bigEndian
        var bytes = Data("OpenDesktop/S10-17/auth/v1/\(role)/\(uuid.uuidString.lowercased())/".utf8)
        withUnsafeBytes(of: &epochBE) { bytes.append(contentsOf: $0) }
        bytes.append(helperNonce); bytes.append(appNonce)
        return bytes
    }
    public static func sign(capability: Data, role: String, run: String, epoch: UInt64, helperNonce: Data, appNonce: Data) -> Data? {
        guard capability.count == 32,
              let message = transcript(role: role, run: run, epoch: epoch, helperNonce: helperNonce, appNonce: appNonce) else { return nil }
        return Data(HMAC<SHA256>.authenticationCode(for: message, using: SymmetricKey(data: capability)))
    }
    public static func verify(_ mac: Data, capability: Data, role: String, run: String, epoch: UInt64, helperNonce: Data, appNonce: Data) -> Bool {
        guard mac.count == 32, capability.count == 32,
              let message = transcript(role: role, run: run, epoch: epoch, helperNonce: helperNonce, appNonce: appNonce) else { return false }
        return HMAC<SHA256>.isValidAuthenticationCode(mac, authenticating: message, using: SymmetricKey(data: capability))
    }
}
