import Foundation

/// Experimental GPU v2 records; all v1 decoding is performed only after an
/// exact v2 header check, so these messages cannot be accepted as CPU v1.
public enum IOSurfaceGPUWire {
    public typealias Identity = IOSurfaceFrameWire.Identity
    public typealias Descriptor = IOSurfaceFrameWire.Descriptor
    public typealias Token = IOSurfaceFrameWire.Token
    public static let drain: UInt8 = 4, presented: UInt8 = 5, requestDrain: UInt8 = 6

    private static func header(_ opcode: UInt8) -> Data { Data([0x4f, 0x44, 0x49, 0x53, 0, 2, opcode, 0]) }
    private static func valid(_ data: Data, opcode: UInt8, length: Int) -> Bool {
        data.count == length && data.prefix(8) == header(opcode)
    }
    private static func v2(_ value: Data) -> Data { var d = Data(value); d[5] = 2; return d }
    private static func v1(_ value: Data) -> Data { var d = Data(value); d[5] = 1; return d }
    public static func descriptor(_ value: Descriptor) -> Data { v2(value.encode()) }
    public static func token(_ value: Token) -> Data { v2(value.encode()) }
    public static func close(_ identity: Identity) -> Data { v2(IOSurfaceFrameWire.closeRequest(identity)) }
    public static func decodeDescriptor(_ value: Data) -> Descriptor? {
        let d = Data(value); guard valid(d, opcode: 1, length: 80) else { return nil }
        return Descriptor.decode(v1(d))
    }
    public static func decodeToken(_ value: Data) -> Token? {
        let d = Data(value); guard valid(d, opcode: 2, length: 80) else { return nil }
        return Token.decode(v1(d))
    }
    public static func decodeClose(_ value: Data) -> Identity? {
        let d = Data(value); guard valid(d, opcode: 3, length: 48) else { return nil }
        return IOSurfaceFrameWire.decodeClose(v1(d))
    }
    public static func drainRequest(identity: Identity, tokens: [Token]) -> Data? {
        guard tokens.count <= 2, tokens.allSatisfy({ $0.identity == identity }),
              Set(tokens.map(\.lease)).count == tokens.count,
              Set(tokens.map(\.slot)).count == tokens.count,
              tokens.map(\.lease) == tokens.map(\.lease).sorted() else { return nil }
        var d = header(drain); d.append(close(identity).dropFirst(8)); append(UInt32(tokens.count), to: &d)
        d.append(contentsOf: [0, 0, 0, 0])
        for t in tokens { d.append(token(t).dropFirst(8)) }
        d.append(contentsOf: repeatElement(0, count: (2 - tokens.count) * 72))
        return d
    }
    public static func decodeDrain(_ value: Data) -> (Identity, [Token])? {
        let d = Data(value); guard valid(d, opcode: drain, length: 200),
              let identity = decodeIdentity(d), let count = read32(d, 48), count <= 2,
              d[52..<56].allSatisfy({ $0 == 0 }) else { return nil }
        var tokens: [Token] = []
        for i in 0..<2 {
            let body = d.subdata(in: (56 + i * 72)..<(128 + i * 72))
            if i < Int(count) {
                var record = header(2); record.append(body)
                guard let t = decodeToken(record), t.identity == identity else { return nil }
                tokens.append(t)
            } else if body.contains(where: { $0 != 0 }) { return nil }
        }
        guard drainRequest(identity: identity, tokens: tokens) == d else { return nil }
        return (identity, tokens)
    }
    public static func presentedRequest(token: Token, timeNs: UInt64) -> Data? {
        guard timeNs > 0 else { return nil }
        var d = header(presented); d.append(self.token(token).dropFirst(8)); append(timeNs, to: &d); return d
    }
    public static func decodePresented(_ value: Data) -> (Token, UInt64)? {
        let d = Data(value); guard valid(d, opcode: presented, length: 88) else { return nil }
        var record = header(2); record.append(d[8..<80])
        guard let token = decodeToken(record), let time = read64(d, 80), time > 0 else { return nil }
        return (token, time)
    }
    public static func requestDrainRecord(_ identity: Identity) -> Data {
        var d = header(requestDrain); d.append(close(identity).dropFirst(8)); return d
    }
    public static func decodeRequestDrain(_ value: Data) -> Identity? {
        let d = Data(value); guard valid(d, opcode: requestDrain, length: 48) else { return nil }
        return decodeIdentity(d)
    }
    public static func successReply(_ value: Data) -> Data? {
        let d = Data(value); guard d.count >= 8 else { return nil }
        switch d[6] {
        case 1: guard decodeDescriptor(d) != nil else { return nil }
        case 2: guard decodeToken(d) != nil else { return nil }
        case 3: guard decodeClose(d) != nil else { return nil }
        case drain: guard decodeDrain(d) != nil else { return nil }
        case presented: guard decodePresented(d) != nil else { return nil }
        case requestDrain: guard decodeRequestDrain(d) != nil else { return nil }
        default: return nil
        }
        var result = d; result[6] |= 0x80; result.append(contentsOf: repeatElement(0, count: 8)); return result
    }
    public static func isSuccess(_ reply: Data, request: Data) -> Bool { successReply(request) == reply }
    private static func decodeIdentity(_ d: Data) -> Identity? {
        guard d.count >= 48, let epoch = read64(d, 24) else { return nil }
        return Identity(run: d.subdata(in: 8..<24), epoch: epoch, pool: d.subdata(in: 32..<48))
    }
    private static func append<T: FixedWidthInteger>(_ v: T, to d: inout Data) {
        var be = v.bigEndian; withUnsafeBytes(of: &be) { d.append(contentsOf: $0) }
    }
    private static func read32(_ d: Data, _ i: Int) -> UInt32? {
        guard d.count >= i + 4 else { return nil }; return d[i..<i+4].reduce(0) { ($0 << 8) | UInt32($1) }
    }
    private static func read64(_ d: Data, _ i: Int) -> UInt64? {
        guard d.count >= i + 8 else { return nil }; return d[i..<i+8].reduce(0) { ($0 << 8) | UInt64($1) }
    }
}
