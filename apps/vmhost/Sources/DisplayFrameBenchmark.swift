import Darwin
import Foundation
import ODHostABI

/// Opt-in S10-10 producer. It owns one firmware board through the existing input-owner C ABI,
/// publishes its guest-written frame over the unchanged ODFT v1 stream, and waits for the matching
/// Metal presentation acknowledgement before allowing the guest to advance another generation.
struct DisplayFrameBenchmarkOptions {
    let frameFD: Int32
    let acknowledgementFD: Int32
    let imagePath: String
    let width: UInt32
    let height: UInt32
    let samples: Int
    let progress: Bool

    static func parse(_ arguments: [String]) throws -> DisplayFrameBenchmarkOptions? {
        guard arguments.contains("--display-frame-benchmark") else { return nil }
        var frameFD: Int32 = -1
        var acknowledgementFD: Int32 = -1
        var imagePath: String?
        var width: UInt32?
        var height: UInt32?
        var samples = 20
        var progress = false
        var index = 0
        while index < arguments.count {
            if arguments[index] == "--display-benchmark-progress" {
                progress = true
                index += 1
                continue
            }
            guard index + 1 < arguments.count else { throw FrameTransportError.usage }
            let value = arguments[index + 1]
            switch arguments[index] {
            case "--socket-fd":
                guard let parsed = Int32(value), parsed >= 0 else { throw FrameTransportError.usage }
                frameFD = parsed
            case "--display-frame-benchmark": imagePath = value
            case "--display-benchmark-ack-fd":
                guard let parsed = Int32(value), parsed >= 0 else { throw FrameTransportError.usage }
                acknowledgementFD = parsed
            case "--display-benchmark-width":
                guard let parsed = UInt32(value), parsed > 0 else { throw FrameTransportError.usage }
                width = parsed
            case "--display-benchmark-height":
                guard let parsed = UInt32(value), parsed > 0 else { throw FrameTransportError.usage }
                height = parsed
            case "--display-benchmark-samples":
                guard let parsed = Int(value), (1...100).contains(parsed) else { throw FrameTransportError.usage }
                samples = parsed
            default: break
            }
            index += 2
        }
        guard frameFD >= 0, acknowledgementFD >= 0, frameFD != acknowledgementFD,
              let imagePath, let width, let height,
              width <= 4096, height <= 2304,
              UInt64(width) * UInt64(height) * 4 <= 64 * 1024 * 1024 else {
            throw FrameTransportError.usage
        }
        return DisplayFrameBenchmarkOptions(frameFD: frameFD, acknowledgementFD: acknowledgementFD,
                                            imagePath: imagePath, width: width, height: height, samples: samples, progress: progress)
    }
}

private final class BenchmarkBoardOwner {
    private(set) var handle: od_input_machine_handle_v1 = 0

    func create(imagePath: String) throws {
        let required = vmhost_input_required_capabilities_v1()
        guard od_input_abi_version() == vmhost_input_abi_version_v1(),
              od_input_abi_capabilities() & required == required else {
            throw FrameTransportError.displayABI("input ABI version/capability mismatch", od_input_abi_version())
        }
        var image = try Data(contentsOf: URL(fileURLWithPath: imagePath), options: [.mappedIfSafe])
        guard image.count <= 4 * 1024 * 1024 else { throw FrameTransportError.usage }
        if image.count < 4 * 1024 * 1024 { image.append(contentsOf: repeatElement(0, count: 4 * 1024 * 1024 - image.count)) }
        var config = od_input_machine_config_v1()
        config.abi_version = vmhost_input_abi_version_v1()
        config.struct_size = vmhost_input_machine_config_size_v1()
        config.flags = 0 // the measured guest is a display probe and has no xHCI device
        config.reserved = 0
        var created: od_input_machine_handle_v1 = 0
        let status = image.withUnsafeBytes { bytes in
            od_input_machine_create_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &config, &created)
        }
        guard status == 0, created != 0 else {
            throw FrameTransportError.displayABI("od_input_machine_create_v1", status)
        }
        handle = created
    }

    func snapshot() throws -> od_input_display_info_v1 {
        guard handle != 0 else { throw FrameTransportError.displayABI("display snapshot without owner", 1) }
        var info = od_input_display_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        let status = od_input_machine_display_v1(handle, &info)
        guard status == 0 else { throw FrameTransportError.displayABI("od_input_machine_display_v1", status) }
        return info
    }

    func runChunk() throws {
        guard handle != 0 else { throw FrameTransportError.displayABI("run without owner", 1) }
        var result = od_input_run_result_v1()
        result.abi_version = vmhost_input_abi_version_v1()
        result.struct_size = vmhost_input_run_result_size_v1()
        let status = od_input_machine_run_v1(handle, 1_000_000, &result)
        guard status == 0, result.outcome == 1, result.retired == 1_000_000 else {
            throw FrameTransportError.displayABI("bounded benchmark run did not exhaust one full chunk", status)
        }
    }

    func readFrame(_ destination: UnsafeMutablePointer<UInt8>, _ length: Int,
                   _ output: inout od_display_frame_info) -> UInt32 {
        guard handle != 0 else { return UInt32(OD_DISPLAY_STATUS_INTERNAL_ERROR.rawValue) }
        var info = od_input_display_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        let status = od_input_machine_read_frame_v1(handle, destination, length, &info)
        guard status == UInt32(OD_INPUT_STATUS_OK_V1) else {
            if status == UInt32(OD_INPUT_STATUS_STALE_EVENT_V1) { return OD_DISPLAY_STATUS_MODE_CHANGED.rawValue }
            if status == UInt32(OD_INPUT_STATUS_INVALID_ARGUMENT_V1) { return OD_DISPLAY_STATUS_BUFFER_LENGTH.rawValue }
            return OD_DISPLAY_STATUS_INTERNAL_ERROR.rawValue
        }
        output.width = info.width
        output.height = info.height
        output.stride = info.stride
        output.format = info.format
        output.generation = info.frame_generation
        output.mode_change_count = info.mode_epoch
        return OD_DISPLAY_STATUS_OK.rawValue
    }

    func destroy() {
        guard handle != 0 else { return }
        let status = od_input_machine_destroy_v1(handle)
        if status != 0 { fputs("S10_BENCH|owner_destroy_error|status=\(status)\n", stderr) }
        handle = 0
    }
}

enum DisplayFrameBenchmark {
    static func run(_ options: DisplayFrameBenchmarkOptions) -> Int32 {
        var noPipe: Int32 = 1
        _ = setsockopt(options.acknowledgementFD, SOL_SOCKET, SO_NOSIGPIPE, &noPipe,
                       socklen_t(MemoryLayout<Int32>.size))
        let owner = BenchmarkBoardOwner()
        var stream: OwnerFrameStream?
        defer {
            if let stream { stream.close() } else { Darwin.close(options.frameFD) }
            owner.destroy()
            Darwin.close(options.acknowledgementFD)
        }
        do {
            try owner.create(imagePath: options.imagePath)
            let initial = try runUntilFrame(owner, width: options.width, height: options.height, generationAfter: 0,
                                            progress: options.progress)
            var mode = displayMode(from: initial)
            let read: (UnsafeMutablePointer<UInt8>, Int, inout od_display_frame_info) -> UInt32 = { destination, length, output in
                owner.readFrame(destination, length, &output)
            }
            let onPublish: (UInt64, UInt64, UInt64, UInt64) -> Void = { generation, wall, cpu, published in
                fputs("S10_BENCH|publish|gen=\(generation)|device_to_slot_ns=\(wall)|vmhost_cpu_ns=\(cpu)|publish_mach_ns=\(published)\n", stderr)
            }
            stream = try DisplaySmoke.openOwnerFrameStream(on: options.frameFD, mode: mode, read: read,
                                                            benchmarkSample: onPublish)
            var presentedWarmup = false
            var measured = 0
            var attempts = 0
            var dropped = 0
            let maxAttempts = options.samples * 3 + 3
            while measured < options.samples && attempts < maxAttempts {
                if attempts > 0 {
                    _ = try runUntilFrame(owner, width: options.width, height: options.height,
                                          generationAfter: mode.generation, progress: options.progress)
                    let next = try owner.snapshot()
                    guard next.frame_generation == mode.generation + 1,
                          next.mode_epoch == mode.mode_change_count else {
                        throw FrameTransportError.hostRefusal("benchmark guest generation skipped or mode changed")
                    }
                    mode = displayMode(from: next)
                    guard let stream else { throw FrameTransportError.channel("benchmark frame stream was released") }
                    _ = try DisplaySmoke.publishOwnerFrame(stream: stream, mode: mode, read: read,
                                                            benchmarkSample: onPublish)
                }
                attempts += 1
                let (ackGeneration, presentedMachNs) = try waitForPresentation(options.acknowledgementFD, timeoutMs: 15_000)
                guard ackGeneration == mode.generation else {
                    throw FrameTransportError.channel("presentation acknowledgement generation \(ackGeneration) != \(mode.generation)")
                }
                if presentedMachNs == 0 {
                    dropped += 1
                    fputs("S10_BENCH|dropped|gen=\(mode.generation)|reason=presentedTime_zero\n", stderr)
                    continue
                }
                if !presentedWarmup {
                    presentedWarmup = true
                    fputs("S10_BENCH|warmup|gen=\(mode.generation)|present_mach_ns=\(presentedMachNs)\n", stderr)
                    continue
                }
                measured += 1
                fputs("S10_BENCH|sample|index=\(measured)|gen=\(mode.generation)|present_mach_ns=\(presentedMachNs)\n", stderr)
            }
            guard presentedWarmup, measured == options.samples else {
                throw FrameTransportError.channel("only \(measured)/\(options.samples) measured presentations succeeded after \(attempts) attempts")
            }
            fputs("S10_BENCH|complete|width=\(options.width)|height=\(options.height)|warmup=1|samples=\(measured)|attempts=\(attempts)|dropped=\(dropped)|coalesced=\(stream?.statistics ?? "unavailable")\n", stderr)
            return VMHostExitStatus.ok
        } catch {
            fputs("S10_BENCH|failed|error=\(error)\n", stderr)
            return VMHostExitStatus.failed
        }
    }

    private static func runUntilFrame(_ owner: BenchmarkBoardOwner, width: UInt32, height: UInt32,
                                      generationAfter: UInt64, progress: Bool = false) throws -> od_input_display_info_v1 {
        for chunk in 1...512 {
            let info = try owner.snapshot()
            // INPUT_HOST_ABI_V1 exposes only DISPLAY_FLAG_ACTIVE. Frame presence is the
            // independently published nonzero generation, not a second flags bit.
            if s10BenchmarkHasNewActiveFrame(flags: info.flags, generation: info.frame_generation,
                                             generationAfter: generationAfter) {
                guard info.width == width, info.height == height, info.stride == width * 4,
                      info.format == 1, info.mode_epoch == 1 else {
                    throw FrameTransportError.hostRefusal("benchmark guest mode metadata mismatch")
                }
                return info
            }
            try owner.runChunk()
            if progress && chunk % 16 == 0 {
                let progressInfo = try owner.snapshot()
                fputs("S10_BENCH|guest_progress|chunks=\(chunk)|flags=\(progressInfo.flags)|width=\(progressInfo.width)|height=\(progressInfo.height)|generation=\(progressInfo.frame_generation)\n", stderr)
            }
        }
        throw FrameTransportError.channel("benchmark guest did not produce the next frame within 512 bounded chunks")
    }

    private static func displayMode(from info: od_input_display_info_v1) -> od_display_mode {
        od_display_mode(abi_version: vmhost_display_abi_version_v1(), struct_size: UInt32(OD_DISPLAY_MODE_SIZE_V1),
                        width: info.width, height: info.height, stride: info.stride, format: info.format,
                        flags: vmhost_display_mode_flag_active(), reserved: 0, generation: info.frame_generation,
                        mode_change_count: info.mode_epoch)
    }

    private static func waitForPresentation(_ fd: Int32, timeoutMs: Int32) throws -> (UInt64, UInt64) {
        var pollFD = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        let ready = Darwin.poll(&pollFD, 1, timeoutMs)
        guard ready > 0, pollFD.revents & Int16(POLLIN) != 0 else {
            throw FrameTransportError.channel("timed out waiting for Metal presentation acknowledgement")
        }
        var bytes = [UInt8](repeating: 0, count: 16)
        var received = 0
        while received < bytes.count {
            let result = bytes.withUnsafeMutableBytes { raw in
                Darwin.recv(fd, raw.baseAddress!.advanced(by: received), raw.count - received, 0)
            }
            if result > 0 { received += result }
            else if result < 0 && errno == EINTR { continue }
            else { throw FrameTransportError.channel("presentation acknowledgement closed before 16 bytes") }
        }
        func readU64(_ offset: Int) -> UInt64 {
            var value: UInt64 = 0
            for index in 0..<8 { value |= UInt64(bytes[offset + index]) << UInt64(index * 8) }
            return value
        }
        return (readU64(0), readU64(8))
    }
}

func s10BenchmarkHasNewActiveFrame(flags: UInt32, generation: UInt64, generationAfter: UInt64) -> Bool {
    flags & 1 != 0 && generation > generationAfter
}

func s10BenchmarkMachTimeNs() -> UInt64 {
    var timebase = mach_timebase_info_data_t()
    mach_timebase_info(&timebase)
    guard timebase.denom != 0 else { return 0 }
    return mach_absolute_time() &* UInt64(timebase.numer) / UInt64(timebase.denom)
}

func s10BenchmarkThreadCPUTimeNs() -> UInt64 {
    var value = timespec()
    guard clock_gettime(CLOCK_THREAD_CPUTIME_ID, &value) == 0 else { return 0 }
    return UInt64(value.tv_sec) &* 1_000_000_000 &+ UInt64(value.tv_nsec)
}
