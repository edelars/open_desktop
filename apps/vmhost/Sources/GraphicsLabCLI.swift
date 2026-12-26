#if OD_GRAPHICS_LAB
import Foundation
import ODHostABI

enum GraphicsLabCLI {
    static func run(args: [String]) -> Int32 {
        guard args.count == 5, args[0] == "--graphics-lab",
              let width = UInt32(args[1]), (1...800).contains(width),
              let height = UInt32(args[2]), (1...600).contains(height),
              let rgb = parseColor(args[3]), !args[4].isEmpty else {
            return usage("expected --graphics-lab WIDTH HEIGHT COLOR_HEX OUTPUT_PATH")
        }
        let (pixelCount, overflowA) = Int(width).multipliedReportingOverflow(by: Int(height))
        let (byteCount, overflowB) = pixelCount.multipliedReportingOverflow(by: 4)
        guard !overflowA, !overflowB else { return usage("image size overflow") }
        var pixels = Data(count: byteCount)
        var report = od_graphics_lab_report_v1()
        let red = (rgb >> 16) & 0xff
        let green = rgb & 0x00ff_00
        let blue = rgb & 0xff
        let rgba = red | green | (blue << 16) | 0xff00_0000
        let status = pixels.withUnsafeMutableBytes { (rawBuffer: UnsafeMutableRawBufferPointer) -> Int32 in
            guard let baseAddress = rawBuffer.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return 70 }
            return od_graphics_lab_run_v1(width, height, rgba, baseAddress, rawBuffer.count, &report)
        }
        guard status == 0 else {
            switch status {
            case 64: return usage("invalid graphics laboratory request")
            case 69: return failure("Metal system device unavailable", code: 69)
            default: return failure("graphics queue or Metal backend failed (status \(status))", code: 70)
            }
        }
        let deviceName = withUnsafePointer(to: &report.device_name) { pointer in
            pointer.withMemoryRebound(to: CChar.self, capacity: 128) { String(cString: $0) }
        }
        let output: [String: Any] = [
            "width": report.width,
            "height": report.height,
            "color_hex": String(format: "%06X", rgb),
            "epoch": report.epoch,
            "target_fence": report.target_fence,
            "zero_present_fence": report.zero_present_fence,
            "clear_fence": report.clear_fence,
            "present_fence": report.present_fence,
            "repeat_present_fence": report.repeat_present_fence,
            "destroy_fence": report.destroy_fence,
            "device": deviceName,
            "event_value": report.event_value,
            "event_completed": report.event_completed == 1,
            "ack_count": report.ack_count,
            "image_hidden": report.image_hidden == 1,
            "output_bytes": report.output_bytes,
            "output_path": URL(fileURLWithPath: args[4]).standardizedFileURL.path,
        ]
        let json: Data
        do {
            json = try JSONSerialization.data(withJSONObject: output, options: [.sortedKeys, .fragmentsAllowed])
        } catch {
            return failure("cannot encode report: \(error.localizedDescription)", code: 70)
        }
        guard let line = String(data: json, encoding: .utf8) else { return failure("cannot encode report", code: 70) }
        do {
            try pixels.write(to: URL(fileURLWithPath: args[4]), options: .atomic)
        } catch {
            return failure("cannot write output: \(error.localizedDescription)", code: 74)
        }
        print(line)
        return 0
    }

    private static func parseColor(_ value: String) -> UInt32? {
        let digits = value.hasPrefix("#") ? String(value.dropFirst()) : value
        guard digits.utf8.count == 6, digits.utf8.allSatisfy({
            ($0 >= 48 && $0 <= 57) || ($0 >= 65 && $0 <= 70) || ($0 >= 97 && $0 <= 102)
        }) else { return nil }
        return UInt32(digits, radix: 16)
    }

    private static func usage(_ message: String) -> Int32 {
        fputs("od-vmhost: graphics-lab: \(message)\n", stderr)
        return 64
    }

    private static func failure(_ message: String, code: Int32) -> Int32 {
        fputs("od-vmhost: graphics-lab: \(message)\n", stderr)
        return code
    }
}
#endif
