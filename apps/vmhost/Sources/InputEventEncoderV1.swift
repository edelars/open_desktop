import Foundation
#if canImport(ODShared)
import ODShared
#endif

// The conversion of one ODIT record of the UI into one `od_input_event_v1` (docs/specs/INPUT_HOST_ABI_V1.md section 3.1, 64 bytes,
// little-endian). It serves two sinks with the same bytes: the in-process firmware owner of the test profile 16
// (`FirmwareInputOwner`, which hands the bytes to the C ABI) and the input pipe of the executor of profile 128
// (`WindowsMachineRunner`, protocols/control/EXECUTOR_CHANNELS_V1.md section 2.2).
//
// This file holds only the conversion and the rules that need no sink: which record has no event, and the epoch of an absolute
// pointer position. What a sink does with a refusal (the C ABI status, `EAGAIN` of the pipe) stays with the sink.

enum InputEventEncoderV1 {
    static let recordSize = 64
    /// `OD_INPUT_ABI_VERSION_V1` (INPUT_HOST_ABI_V1.md section 2). The XCTest compares it with `vmhost_input_abi_version_v1()`.
    static let abiVersion: UInt32 = 0x0001_0000

    /// Section 4 of the ABI document.
    enum Kind: UInt32 {
        case key = 1
        case pointerMotion = 2
        case button = 3
        case focusLost = 4
    }

    /// `flags` bit 0 of `POINTER_MOTION`: `abs_x`, `abs_y` and `mode_epoch` are valid.
    static let absoluteValidFlag: UInt32 = 1

    /// Why a record became no event.
    enum Skip: Equatable {
        /// `FOCUS GAINED`: the gain is not an event of the ABI; only the loss is.
        case focusGained
        /// A usage page that is neither keyboard nor button (the UI never sends one; the host does not invent an event for it).
        case unsupportedUsage
        /// `PAN` is rejected whole, including any absolute component (INPUT_TRANSPORT_V2 section 4).
        case pan
        /// A pointer button DOWN without a position of the current epoch: its event would name no epoch.
        case buttonWithoutPosition
        /// A motion whose absolute part is stale (another epoch than the current one, or out of range) and has nothing else.
        case staleAbsolute
    }

    enum Output: Equatable {
        /// The 64 bytes. `droppedStaleAbsolute`: the absolute part of a motion was stale and was removed, the wheel part remains.
        case record([UInt8], droppedStaleAbsolute: Bool)
        case skip(Skip)
    }

    /// `lastAbsoluteEpoch`: the epoch of the last absolute position that the sink accepted (nil after a button DOWN, a focus loss
    /// and at the start); `currentEpoch`: the epoch of the display mode that the user sees now (nil without a mode).
    static func encode(_ record: InputRecord, lastAbsoluteEpoch: UInt64?, currentEpoch: UInt64?) -> Output {
        var event = Fields()
        switch record {
        case .focus(gained: true):
            return .skip(.focusGained)
        case .focus(gained: false):
            event.kind = .focusLost
        case .usage(let usage):
            switch usage.page {
            case InputUsagePage.keyboard: event.kind = .key
            case InputUsagePage.button: event.kind = .button
            default: return .skip(.unsupportedUsage)
            }
            event.usagePage = usage.page
            event.usage = usage.id
            event.value = usage.down ? 1 : 0
            if usage.page == InputUsagePage.button && usage.down {
                guard let lastAbsoluteEpoch, let currentEpoch, lastAbsoluteEpoch == currentEpoch else {
                    return .skip(.buttonWithoutPosition)
                }
                event.modeEpoch = lastAbsoluteEpoch
            }
        case .motion(let motion):
            if motion.pan != 0 { return .skip(.pan) }
            event.kind = .pointerMotion
            event.wheel = motion.wheel
            var dropped = false
            if motion.absValid {
                if let currentEpoch, currentEpoch == motion.modeChangeCount, motion.absX <= 32_767, motion.absY <= 32_767 {
                    event.flags = absoluteValidFlag
                    event.modeEpoch = motion.modeChangeCount
                    event.absX = UInt16(motion.absX)
                    event.absY = UInt16(motion.absY)
                } else {
                    if motion.wheel == 0 { return .skip(.staleAbsolute) }
                    dropped = true
                }
            }
            return .record(event.bytes(), droppedStaleAbsolute: dropped)
        }
        return .record(event.bytes(), droppedStaleAbsolute: false)
    }

    /// The epoch to remember after the sink accepted `record`: the epoch of an absolute position, nil after a button DOWN and
    /// after a focus loss, the previous value otherwise.
    static func lastAbsoluteEpoch(afterAccepting record: InputRecord, currentEpoch: UInt64?, previous: UInt64?) -> UInt64? {
        switch record {
        case .focus(gained: false): return nil
        case .usage(let usage) where usage.page == InputUsagePage.button && usage.down: return nil
        case .motion(let motion) where motion.absValid && motion.pan == 0 && currentEpoch == motion.modeChangeCount:
            return motion.modeChangeCount
        default: return previous
        }
    }

    private struct Fields {
        var kind = Kind.key
        var flags: UInt32 = 0
        var modeEpoch: UInt64 = 0
        var usagePage: UInt16 = 0
        var usage: UInt16 = 0
        var value: UInt32 = 0
        var absX: UInt16 = 0
        var absY: UInt16 = 0
        var wheel: Int32 = 0

        func bytes() -> [UInt8] {
            var out = [UInt8]()
            out.reserveCapacity(InputEventEncoderV1.recordSize)
            func put<T: FixedWidthInteger>(_ value: T) {
                withUnsafeBytes(of: value.littleEndian) { out.append(contentsOf: $0) }
            }
            put(InputEventEncoderV1.abiVersion)       // 0
            put(UInt32(InputEventEncoderV1.recordSize)) // 4
            put(kind.rawValue)                        // 8
            put(flags)                                // 12
            put(modeEpoch)                            // 16
            put(usagePage)                            // 24
            put(usage)                                // 26
            put(value)                                // 28
            put(absX)                                 // 32
            put(absY)                                 // 34
            put(wheel)                                // 36
            put(Int32(0))                             // 40: pan, always 0 (PAN is refused above)
            out.append(contentsOf: [UInt8](repeating: 0, count: 20)) // 44: reserved[5]
            return out
        }
    }
}
