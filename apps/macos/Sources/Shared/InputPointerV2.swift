import Foundation

/// Absolute pointer mapping for INPUT_TRANSPORT_V2. Kept separate from the v1 guest-pixel mapping so the two wire
/// contracts cannot accidentally reinterpret one another's coordinates.
public struct HostPointerFrameV2: Equatable {
    public let width: Int
    public let height: Int
    public let modeEpoch: UInt64

    public init(width: Int, height: Int, modeEpoch: UInt64) {
        self.width = width
        self.height = height
        self.modeEpoch = modeEpoch
    }
}

public struct HIDAbsolutePointerV2: Equatable {
    public let x: UInt16
    public let y: UInt16
    public let modeEpoch: UInt64
}

/// Maps AppKit view points to the fixed xHCI absolute HID range. The caller must supply the currently shown frame and
/// drawable dimensions for each event; this type intentionally has no cached window or mode state.
public struct HostPointerMapperV2 {
    public static let hidMaximum: UInt32 = 32_767

    private let boundsWidth: Double
    private let boundsHeight: Double
    private let drawableWidth: Int
    private let drawableHeight: Int
    private let frame: HostPointerFrameV2
    private let viewport: Viewport
    private let visible: Viewport

    public init?(
        boundsWidth: Double,
        boundsHeight: Double,
        drawableWidth: Int,
        drawableHeight: Int,
        mode: PresentMode,
        frame: HostPointerFrameV2?
    ) {
        guard boundsWidth.isFinite, boundsHeight.isFinite, boundsWidth > 0, boundsHeight > 0,
              (1...32_768).contains(drawableWidth), (1...32_768).contains(drawableHeight),
              let frame, (1...Int(InputProtocol.maxWidth)).contains(frame.width),
              (1...Int(InputProtocol.maxHeight)).contains(frame.height)
        else { return nil }
        let full = ViewportLayout.viewport(
            mode: mode, frameWidth: frame.width, frameHeight: frame.height,
            targetWidth: drawableWidth, targetHeight: drawableHeight)
        let clipped = full.clipped(targetWidth: drawableWidth, targetHeight: drawableHeight)
        guard !full.isEmpty, !clipped.isEmpty else { return nil }
        self.boundsWidth = boundsWidth
        self.boundsHeight = boundsHeight
        self.drawableWidth = drawableWidth
        self.drawableHeight = drawableHeight
        self.frame = frame
        viewport = full
        visible = clipped
    }

    /// Returns nil outside the view, in letterbox/cropped-away areas, or when no current shown-frame mapper was created.
    /// AppKit point coordinates have a bottom-left origin; drawable and HID Y coordinates have a top-left origin.
    public func absolute(pointX: Double, pointY: Double) -> HIDAbsolutePointerV2? {
        guard pointX.isFinite, pointY.isFinite,
              pointX >= 0, pointX <= boundsWidth, pointY >= 0, pointY <= boundsHeight,
              let pixelX = pixelIndex(pointX * Double(drawableWidth) / boundsWidth, limit: drawableWidth),
              let pixelY = pixelIndex((boundsHeight - pointY) * Double(drawableHeight) / boundsHeight, limit: drawableHeight),
              pixelX >= visible.x, pixelX < visible.x + visible.width,
              pixelY >= visible.y, pixelY < visible.y + visible.height,
              let guestX = mapAxis(pixel: pixelX, origin: viewport.x, length: viewport.width, count: frame.width),
              let guestY = mapAxis(pixel: pixelY, origin: viewport.y, length: viewport.height, count: frame.height),
              let hidX = normalize(guest: guestX, count: frame.width),
              let hidY = normalize(guest: guestY, count: frame.height)
        else { return nil }
        return HIDAbsolutePointerV2(x: hidX, y: hidY, modeEpoch: frame.modeEpoch)
    }

    private func pixelIndex(_ position: Double, limit: Int) -> Int? {
        guard position.isFinite, limit > 0 else { return nil }
        if position <= 0 { return 0 }
        if position >= Double(limit) { return limit - 1 }
        let floored = position.rounded(.down)
        guard floored >= 0, floored < Double(limit) else { return nil }
        return Int(floored)
    }

    /// Stretch endpoints over the full viewport, even when only a crop intersects the drawable.
    private func mapAxis(pixel: Int, origin: Int, length: Int, count: Int) -> Int? {
        guard length > 0, count > 0 else { return nil }
        if count == 1 { return 0 }
        if length == 1 { return count / 2 } // round-half-up((count - 1) / 2)
        let offset = Int64(pixel) - Int64(origin)
        guard offset >= 0, offset < Int64(length),
              let scaled = checkedMultiply(offset, Int64(count - 1)),
              let rounded = roundHalfUp(scaled, Int64(length - 1)),
              rounded >= 0, rounded < Int64(count)
        else { return nil }
        return Int(rounded)
    }

    private func normalize(guest: Int, count: Int) -> UInt16? {
        guard count > 0, guest >= 0, guest < count else { return nil }
        if count == 1 { return 0 }
        guard let scaled = checkedMultiply(Int64(guest), Int64(Self.hidMaximum)),
              let value = roundHalfUp(scaled, Int64(count - 1)),
              value >= 0, value <= Int64(Self.hidMaximum)
        else { return nil }
        return UInt16(value)
    }

    private func checkedMultiply(_ lhs: Int64, _ rhs: Int64) -> Int64? {
        let (product, overflow) = lhs.multipliedReportingOverflow(by: rhs)
        return overflow ? nil : product
    }

    private func roundHalfUp(_ numerator: Int64, _ denominator: Int64) -> Int64? {
        guard numerator >= 0, denominator > 0 else { return nil }
        let (adjusted, overflow) = numerator.addingReportingOverflow(denominator / 2)
        guard !overflow else { return nil }
        return adjusted / denominator
    }
}

public enum InputTransportV2 {
    public static let magic: [UInt8] = [0x4f, 0x44, 0x49, 0x54] // ODIT, versioned explicitly in the header
    public static let version: UInt16 = 2
    public static let headerLength = 16

    public enum HeaderError: Error, Equatable {
        case malformed
        case incompatibleVersion(UInt16)
        case malformedMotion
    }

    /// Checks only the common magic/version prefix. A receiver must reject a different version before inspecting kind,
    /// lengths, or payload, and must close the channel rather than retrying as another version.
    public static func validateHeaderPrefix(_ bytes: [UInt8]) throws {
        guard bytes.count >= 6, Array(bytes[0..<4]) == magic else { throw HeaderError.malformed }
        let received = UInt16(bytes[4]) | (UInt16(bytes[5]) << 8)
        guard received == version else { throw HeaderError.incompatibleVersion(received) }
    }

    /// V2 keeps only absolute position, vertical/horizontal wheel and the mode epoch. Relative dx/dy from v1 has no
    /// v2 interpretation. Payload offsets and validation are specified in INPUT_TRANSPORT_V2.md §4.2.
    public struct Motion: Equatable {
        public var modeEpoch: UInt64 = 0
        public var wheel: Int32 = 0
        public var pan: Int32 = 0
        public var absX: UInt16 = 0
        public var absY: UInt16 = 0
        public var absValid = false

        public init() {}

        public init(
            modeEpoch: UInt64 = 0,
            wheel: Int32 = 0,
            pan: Int32 = 0,
            absX: UInt16 = 0,
            absY: UInt16 = 0,
            absValid: Bool = false
        ) {
            self.modeEpoch = modeEpoch
            self.wheel = wheel
            self.pan = pan
            self.absX = absX
            self.absY = absY
            self.absValid = absValid
        }

        public func encodedPayload() throws -> [UInt8] {
            try validate()
            var bytes: [UInt8] = []
            bytes.appendLE(modeEpoch)
            bytes.appendLE(wheel)
            bytes.appendLE(pan)
            bytes.appendLE(absX)
            bytes.appendLE(absY)
            bytes.appendLE(UInt32(absValid ? 1 : 0))
            bytes.appendLE(UInt64(0))
            return bytes
        }

        public static func decodePayload(_ bytes: [UInt8]) throws -> Motion {
            guard bytes.count == 32 else { throw HeaderError.malformedMotion }
            var value = Motion()
            value.modeEpoch = bytes.readLE(UInt64.self, at: 0)
            value.wheel = bytes.readLE(Int32.self, at: 8)
            value.pan = bytes.readLE(Int32.self, at: 12)
            value.absX = bytes.readLE(UInt16.self, at: 16)
            value.absY = bytes.readLE(UInt16.self, at: 18)
            let flags = bytes.readLE(UInt32.self, at: 20)
            guard flags & ~UInt32(1) == 0, bytes.readLE(UInt64.self, at: 24) == 0 else {
                throw HeaderError.malformedMotion
            }
            value.absValid = flags & 1 != 0
            try value.validate()
            return value
        }

        private func validate() throws {
            if absValid {
                guard absX <= UInt16(HostPointerMapperV2.hidMaximum), absY <= UInt16(HostPointerMapperV2.hidMaximum) else {
                    throw HeaderError.malformedMotion
                }
            } else {
                guard modeEpoch == 0, absX == 0, absY == 0 else { throw HeaderError.malformedMotion }
                guard wheel != 0 || pan != 0 else { throw HeaderError.malformedMotion }
            }
        }
    }

    public enum Message: Equatable {
        case version
        case hello
        case accept(flags: UInt32)
        case focus(gained: Bool)
        case usage(InputUsage)
        case motion(Motion)
        case status(InputStatus)

        public var kind: InputKind {
            switch self {
            case .version: .version
            case .hello: .hello
            case .accept: .accept
            case .focus: .focus
            case .usage: .usage
            case .motion: .motion
            case .status: .status
            }
        }

        public func queueAdapterMessage() -> InputMessage {
            switch self {
            case .version: return .version
            case .hello: return .hello
            case let .accept(flags): return .accept(flags: flags)
            case let .focus(gained): return .focus(gained: gained)
            case let .usage(value): return .usage(value)
            case let .status(value): return .status(value)
            case let .motion(value):
                var internalMotion = InputMotion()
                internalMotion.modeChangeCount = value.modeEpoch
                internalMotion.wheel = value.wheel
                internalMotion.pan = value.pan
                internalMotion.absX = UInt32(value.absX)
                internalMotion.absY = UInt32(value.absY)
                internalMotion.absWidth = value.absValid ? 32_768 : 0
                internalMotion.absHeight = value.absValid ? 32_768 : 0
                internalMotion.absValid = value.absValid
                return .motion(internalMotion)
            }
        }

        public static func adapting(_ message: InputMessage) -> Message? {
            switch message {
            case .version: return .version
            case .hello: return .hello
            case let .accept(flags): return .accept(flags: flags)
            case let .focus(gained): return .focus(gained: gained)
            case let .usage(value): return .usage(value)
            case let .status(value): return .status(value)
            case let .motion(value):
                guard value.dx == 0, value.dy == 0,
                      !value.absValid || (value.absX <= 32_767 && value.absY <= 32_767)
                else { return nil }
                var motion = Motion()
                motion.modeEpoch = value.absValid ? value.modeChangeCount : 0
                motion.wheel = value.wheel
                motion.pan = value.pan
                motion.absX = UInt16(value.absX)
                motion.absY = UInt16(value.absY)
                motion.absValid = value.absValid
                return .motion(motion)
            }
        }

        public func encoded() throws -> [UInt8] {
            let payload: [UInt8]
            switch self {
            case let .motion(value):
                payload = try value.encodedPayload()
            case let .usage(value):
                guard value.page != InputUsagePage.button || (1...3).contains(value.id) else {
                    throw InputProtocolError.malformed("v2 supports pointer buttons 1 through 3")
                }
                return InputMessage.usage(value).encoded().changingInputVersion(to: InputTransportV2.version)
            case .version, .hello, .accept, .focus, .status:
                let v1: InputMessage
                switch self {
                case .version: v1 = .version
                case .hello: v1 = .hello
                case let .accept(flags): v1 = .accept(flags: flags)
                case let .focus(gained): v1 = .focus(gained: gained)
                case let .usage(value): v1 = .usage(value)
                case let .status(value): v1 = .status(value)
                case .motion: preconditionFailure("handled above")
                }
                return v1.encoded().changingInputVersion(to: InputTransportV2.version)
            }
            var bytes = makeHeader(kind: .motion, payloadLength: payload.count)
            bytes.append(contentsOf: payload)
            return bytes
        }
    }

    public enum Direction: Equatable {
        case uiToHost
        case hostToUI
        var inputDirection: InputDirection { self == .uiToHost ? .uiToHost : .hostToUI }
        var maxMessage: Int { self == .uiToHost ? 48 : 48 }
    }

    public struct Decoder {
        private let direction: Direction
        private var buffer: [UInt8] = []
        private var requiredFirstKind: InputKind?

        public init(direction: Direction, requiredFirstKind: InputKind? = nil) {
            self.direction = direction
            self.requiredFirstKind = requiredFirstKind
        }

        public mutating func append(_ bytes: [UInt8]) throws -> [Message] {
            buffer.append(contentsOf: bytes)
            var messages: [Message] = []
            while buffer.count >= headerLength {
                try validateHeaderPrefix(buffer)
                let kind = try Self.parseKind(buffer, direction: direction)
                if let requiredFirstKind, kind != requiredFirstKind {
                    throw InputProtocolError.malformed("first message is \(kind), not \(requiredFirstKind)")
                }
                let payloadLength = kind == .motion ? 32 : kind.payloadLength
                let total = headerLength + payloadLength
                guard buffer.count >= total else { break }
                let payload = Array(buffer[headerLength..<total])
                buffer.removeFirst(total)
                self.requiredFirstKind = nil
                messages.append(try Self.decode(kind, payload))
            }
            guard buffer.count <= direction.maxMessage else { throw InputProtocolError.malformed("input message exceeds buffer limit") }
            return messages
        }

        private static func parseKind(_ bytes: [UInt8], direction: Direction) throws -> InputKind {
            let kindRaw = UInt16(bytes[6]) | (UInt16(bytes[7]) << 8)
            guard let kind = InputKind(rawValue: kindRaw) else { throw InputProtocolError.malformed("unknown kind \(kindRaw)") }
            let sentByUI: Bool
            switch kind {
            case .hello, .focus, .usage, .motion: sentByUI = true
            case .version, .accept, .status: sentByUI = false
            }
            guard direction == .uiToHost ? sentByUI : !sentByUI else {
                throw InputProtocolError.malformed("kind \(kind) has wrong direction")
            }
            guard bytes.readLE(UInt32.self, at: 8) == 0 else { throw InputProtocolError.malformed("reserved is not 0") }
            let expected = kind == .motion ? 32 : kind.payloadLength
            guard Int(bytes.readLE(UInt32.self, at: 12)) == expected else {
                throw InputProtocolError.malformed("payload length does not match kind \(kind)")
            }
            if kind == .version, direction == .hostToUI { throw InputProtocolError.malformed("VERSION with v2") }
            return kind
        }

        private static func decode(_ kind: InputKind, _ payload: [UInt8]) throws -> Message {
            if kind == .motion { return .motion(try Motion.decodePayload(payload)) }
            var frame = makeHeader(kind: kind, payloadLength: payload.count)
            frame.append(contentsOf: payload)
            frame[4] = 1 // common messages retain the exact v1 payload semantics; only this local adapter decodes them.
            var decoder = InputDecoder(direction: kind.sentByUI ? .uiToHost : .hostToUI)
            guard let message = try decoder.append(frame).first else { throw InputProtocolError.malformed("incomplete v2 message") }
            switch message {
            case .version: return .version
            case .hello: return .hello
            case let .accept(flags): return .accept(flags: flags)
            case let .focus(gained): return .focus(gained: gained)
            case let .usage(value):
                guard value.page != InputUsagePage.button || (1...3).contains(value.id) else {
                    throw InputProtocolError.malformed("v2 supports pointer buttons 1 through 3")
                }
                return .usage(value)
            case let .status(value): return .status(value)
            case .motion: throw InputProtocolError.malformed("v1 motion payload in v2")
            }
        }
    }

    private static func makeHeader(kind: InputKind, payloadLength: Int) -> [UInt8] {
        var bytes = magic
        bytes.appendLE(version)
        bytes.appendLE(kind.rawValue)
        bytes.appendLE(UInt32(0))
        bytes.appendLE(UInt32(payloadLength))
        return bytes
    }
}

private extension Array where Element == UInt8 {
    mutating func appendLE<T: FixedWidthInteger>(_ value: T) {
        var little = value.littleEndian
        Swift.withUnsafeBytes(of: &little) { append(contentsOf: $0) }
    }
}

private extension Array where Element == UInt8 {
    func changingInputVersion(to version: UInt16) -> [UInt8] {
        var copy = self
        copy[4] = UInt8(truncatingIfNeeded: version)
        copy[5] = UInt8(truncatingIfNeeded: version >> 8)
        return copy
    }
}
