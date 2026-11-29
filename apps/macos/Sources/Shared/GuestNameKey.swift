import Darwin
import ODUtf8proc

/// Stable key used only to compare shared-folder names as the guest does.
/// Source bytes remain unchanged in bundle and control-protocol structures.
enum GuestNameKeyV1 {
    static func make(_ raw: [UInt8]) -> [UInt8]? {
        guard !raw.isEmpty, !raw.contains(0), raw.count <= Int(utf8proc_ssize_t.max) else { return nil }

        var normalized: UnsafeMutablePointer<utf8proc_uint8_t>?
        let normalizedLength = raw.withUnsafeBufferPointer { bytes in
            utf8proc_map(
                bytes.baseAddress,
                utf8proc_ssize_t(bytes.count),
                &normalized,
                utf8proc_option_t(rawValue: UTF8PROC_STABLE.rawValue | UTF8PROC_DECOMPOSE.rawValue)
            )
        }
        guard normalizedLength >= 0, let normalized else {
            if let normalized { free(normalized) }
            return nil
        }
        defer { free(normalized) }

        var folded: UnsafeMutablePointer<utf8proc_uint8_t>?
        let foldedLength = utf8proc_map(
            normalized,
            normalizedLength,
            &folded,
            utf8proc_option_t(rawValue: UTF8PROC_STABLE.rawValue | UTF8PROC_DECOMPOSE.rawValue | UTF8PROC_CASEFOLD.rawValue)
        )
        guard foldedLength >= 0, let folded else {
            if let folded { free(folded) }
            return nil
        }
        defer { free(folded) }

        return Array(UnsafeBufferPointer(start: folded, count: Int(foldedLength)))
    }
}
