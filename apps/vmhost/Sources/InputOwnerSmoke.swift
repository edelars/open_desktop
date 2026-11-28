import Darwin
import CryptoKit
import Foundation
import ODHostABI
import ODShared

/// Explicit test-only paths exercise v2 socket messages through the public input ABI and one firmware owner.
/// The optional frame transport publishes only that owner's screen-0 pixels; neither mode creates a display session or claims guest delivery.
struct InputOwnerSmokeOptions {
    let inputFD: Int32
    let frameFD: Int32?
    let imagePath: String
    let withXHCI: Bool
    let primeQueueFull: Bool

    static func parse(_ args: [String]) throws -> InputOwnerSmokeOptions? {
        let inputOnly = args.contains("--input-owner-smoke")
        let inputWithFrame = args.contains("--input-owner-frame-smoke")
        guard inputOnly || inputWithFrame else { return nil }
        guard inputOnly != inputWithFrame else { throw InputChannelHostError.setup("choose one input-owner smoke mode") }
        var fd: Int32?
        var frameFD: Int32?
        var image: String?
        var withXHCI = true
        var prime = false
        var version: UInt16 = 0
        var i = 0
        while i < args.count {
            let name = args[i]
            if name == "--input-owner-smoke" || name == "--input-owner-frame-smoke" { i += 1; continue }
            guard i + 1 < args.count else { throw InputChannelHostError.setup("usage: --input-owner-frame-smoke --frame-fd FD --input-fd FD --input-image PATH --input-version 2 [--input-prime-queue-full 1]") }
            let value = args[i + 1]
            switch name {
            case "--input-fd": guard let parsed = Int32(value), parsed >= 0 else { throw InputChannelHostError.setup("invalid --input-fd") }; fd = parsed
            case "--frame-fd": guard let parsed = Int32(value), parsed >= 0 else { throw InputChannelHostError.setup("invalid --frame-fd") }; frameFD = parsed
            case "--input-image": image = value
            case "--input-version": guard let parsed = UInt16(value) else { throw InputChannelHostError.setup("invalid --input-version") }; version = parsed
            case "--input-no-xhci": guard value == "1" else { throw InputChannelHostError.setup("invalid --input-no-xhci") }; withXHCI = false
            case "--input-prime-queue-full": guard value == "1" else { throw InputChannelHostError.setup("invalid --input-prime-queue-full") }; prime = true
            default: throw InputChannelHostError.setup("unknown input-owner option \(name)")
            }
            i += 2
        }
        guard let fd, let image, !image.isEmpty, version == 2,
              (inputWithFrame == (frameFD != nil)), !inputWithFrame || withXHCI else {
            throw InputChannelHostError.setup("usage: --input-owner-frame-smoke --frame-fd FD --input-fd FD --input-image PATH --input-version 2 [--input-prime-queue-full 1]")
        }
        var st = stat()
        guard stat(image, &st) == 0, (st.st_mode & S_IFMT) == S_IFREG, fd != STDIN_FILENO else {
            throw InputChannelHostError.setup("input image must be a regular file and input FD must be inherited")
        }
        guard frameFD != fd else { throw InputChannelHostError.setup("frame and input descriptors must differ") }
        return InputOwnerSmokeOptions(inputFD: fd, frameFD: frameFD, imagePath: image, withXHCI: withXHCI, primeQueueFull: prime)
    }
}

private final class FirmwareInputOwner {
    private(set) var machine: od_input_machine_handle_v1 = 0
    private(set) var endpoint: od_input_endpoint_handle_v1 = 0
    private(set) var mode: InputDisplayMode?
    private var lastSubmittedAbsoluteEpoch: UInt64?
    private(set) var queueFullRetries = 0
    private(set) var staleAbsolute = 0
    private(set) var unsupported = 0
    private(set) var absent = 0
    private(set) var accepted = 0
    private(set) var focusLostAccepted = 0
    private(set) var wheelAcceptedSum: Int64 = 0
    private(set) var frameSHA256: String?

    func publishFrame(on fd: Int32) throws {
        guard machine != 0 else { throw InputChannelHostError.setup("frame publication without machine owner") }
        var inputMode = od_input_display_info_v1()
        inputMode.abi_version = vmhost_input_abi_version_v1()
        inputMode.struct_size = vmhost_input_display_info_size_v1()
        try check(od_input_machine_display_v1(machine, &inputMode), "display_snapshot_for_frame_transport")
        guard inputMode.flags & 1 != 0, inputMode.width == 64, inputMode.height == 48,
              inputMode.stride == 256, inputMode.format == 1, inputMode.mode_epoch == 1,
              inputMode.frame_generation == 1 else {
            throw InputChannelHostError.setup("frame transport requires the active 64x48 owner probe frame")
        }
        let mode = od_display_mode(
            abi_version: vmhost_display_abi_version_v1(),
            struct_size: UInt32(OD_DISPLAY_MODE_SIZE_V1),
            width: inputMode.width,
            height: inputMode.height,
            stride: inputMode.stride,
            format: inputMode.format,
            flags: vmhost_display_mode_flag_active(),
            reserved: 0,
            generation: inputMode.frame_generation,
            mode_change_count: inputMode.mode_epoch
        )
        var inputReadFailure: UInt32?
        let generation: UInt64?
        do {
            generation = try DisplaySmoke.publishOwnerFrame(on: fd, mode: mode) { destination, length, displayInfo in
                var frameInfo = od_input_display_info_v1()
                frameInfo.abi_version = vmhost_input_abi_version_v1()
                frameInfo.struct_size = vmhost_input_display_info_size_v1()
                let inputStatus = od_input_machine_read_frame_v1(self.machine, destination, length, &frameInfo)
                switch inputStatus {
                case UInt32(OD_INPUT_STATUS_OK_V1):
                    displayInfo.width = frameInfo.width
                    displayInfo.height = frameInfo.height
                    displayInfo.stride = frameInfo.stride
                    displayInfo.format = frameInfo.format
                    displayInfo.generation = frameInfo.frame_generation
                    displayInfo.mode_change_count = frameInfo.mode_epoch
                    return OD_DISPLAY_STATUS_OK.rawValue
                case UInt32(OD_INPUT_STATUS_STALE_EVENT_V1):
                    return OD_DISPLAY_STATUS_MODE_CHANGED.rawValue
                case UInt32(OD_INPUT_STATUS_INVALID_ARGUMENT_V1):
                    inputReadFailure = inputStatus
                    return OD_DISPLAY_STATUS_BUFFER_LENGTH.rawValue
                default:
                    inputReadFailure = inputStatus
                    return OD_DISPLAY_STATUS_INTERNAL_ERROR.rawValue
                }
            }
        } catch {
            if let inputReadFailure {
                throw InputChannelHostError.setup("input ABI frame copy failed with status \(inputReadFailure)")
            }
            throw error
        }
        if let inputReadFailure {
            throw InputChannelHostError.setup("input ABI frame copy failed with status \(inputReadFailure)")
        }
        guard let generation else {
            throw InputChannelHostError.setup("same-owner frame became stale before FRAME publication")
        }
        fputs("od-vmhost: input-owner FRAME_TRANSPORT screen=0 generation=\(generation) mode_epoch=\(mode.mode_change_count)\n", stderr)
    }

    func start(imagePath: String, withXHCI: Bool, primeQueueFull: Bool) throws {
        let requiredCapabilities = vmhost_input_required_capabilities_v1()
        guard od_input_abi_version() == vmhost_input_abi_version_v1(),
              od_input_abi_capabilities() & requiredCapabilities == requiredCapabilities else {
            throw InputChannelHostError.setup("input ABI version/capability mismatch")
        }
        var image = try Data(contentsOf: URL(fileURLWithPath: imagePath), options: [.mappedIfSafe])
        guard image.count <= 4 * 1024 * 1024 else { throw InputChannelHostError.setup("firmware image exceeds input ABI fixed size") }
        if image.count < 4 * 1024 * 1024 { image.append(contentsOf: repeatElement(0, count: 4 * 1024 * 1024 - image.count)) }
        var config = od_input_machine_config_v1()
        config.abi_version = vmhost_input_abi_version_v1()
        config.struct_size = vmhost_input_machine_config_size_v1()
        config.flags = withXHCI ? vmhost_input_flag_xhci_v1() : 0
        config.reserved = 0
        var created: od_input_machine_handle_v1 = 0
        let createStatus = image.withUnsafeBytes { bytes in
            od_input_machine_create_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &config, &created)
        }
        try check(createStatus, "machine_create")
        machine = created
        var runResult = od_input_run_result_v1()
        runResult.abi_version = vmhost_input_abi_version_v1()
        runResult.struct_size = vmhost_input_run_result_size_v1()
        let runStatus = od_input_machine_run_v1(machine, 1_000_000, &runResult)
        try check(runStatus, "machine_run")
        guard runResult.outcome == 3 else { throw InputChannelHostError.setup("probe did not halt (outcome \(runResult.outcome))") }
        try refreshMode()
        try readProbeFrame()
        var bound: od_input_endpoint_handle_v1 = 0
        try check(od_input_bind_v1(machine, &bound), "bind")
        endpoint = bound
        var info = od_input_endpoint_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_endpoint_info_size_v1()
        try check(od_input_endpoint_get_info_v1(endpoint, &info), "endpoint_info")
        if primeQueueFull && withXHCI { try primeBoundedQueue() }
        fputs("od-vmhost: input-owner headless board ready epoch=\(mode?.modeChangeCount ?? 0) hid=\((info.flags & 1) != 0) GUEST_DELIVERY=0\n", stderr)
    }

    func refreshMode() throws {
        guard machine != 0 else { mode = nil; return }
        var info = od_input_display_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        try check(od_input_machine_display_v1(machine, &info), "display_snapshot")
        guard info.flags & 1 != 0 else { mode = nil; return }
        mode = InputDisplayMode(modeChangeCount: info.mode_epoch, width: info.width, height: info.height)
    }

    func currentModeSnapshot() -> InputDisplayMode? {
        do {
            try refreshMode()
            return mode
        } catch {
            fputs("od-vmhost: input-owner display snapshot failed: \(error)\n", stderr)
            mode = nil
            return nil
        }
    }

    private func readProbeFrame() throws {
        guard let mode, mode.width == 64, mode.height == 48 else {
            throw InputChannelHostError.setup("headless frame probe expected active 64x48 mode")
        }
        var before = od_input_display_info_v1()
        before.abi_version = vmhost_input_abi_version_v1()
        before.struct_size = vmhost_input_display_info_size_v1()
        try check(od_input_machine_display_v1(machine, &before), "display_snapshot_before_frame")
        guard before.flags & 1 != 0, before.mode_epoch == mode.modeChangeCount,
              before.width == 64, before.height == 48, before.format == 1 else {
            throw InputChannelHostError.setup("headless frame probe display snapshot mismatch")
        }
        let (frameBytes, strideOverflow) = Int(before.stride).multipliedReportingOverflow(by: Int(before.height))
        guard !strideOverflow, frameBytes == 12_288 else {
            throw InputChannelHostError.setup("headless frame probe has unexpected size \(frameBytes)")
        }
        var bytes = [UInt8](repeating: 0, count: frameBytes)
        var info = od_input_display_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        let status = bytes.withUnsafeMutableBufferPointer { buffer in
            od_input_machine_read_frame_v1(machine, buffer.baseAddress, buffer.count, &info)
        }
        try check(status, "read_display_frame")
        guard info.flags & 1 != 0, info.width == 64, info.height == 48, info.stride == 256,
              info.format == 1, info.frame_generation == 1, info.mode_epoch == mode.modeChangeCount else {
            throw InputChannelHostError.setup("headless frame metadata mismatch")
        }
        let digest = SHA256.hash(data: Data(bytes)).map { String(format: "%02x", $0) }.joined()
        let expected = "a738f2f35ccf34d9bca698c40fcca5cc8ab4bda80b58004f6b42a71228a5a3e2"
        guard digest == expected else { throw InputChannelHostError.setup("probe frame SHA-256 mismatch: \(digest)") }
        frameSHA256 = digest
        fputs("od-vmhost: input-owner frame width=\(info.width) height=\(info.height) bytes=\(frameBytes) generation=\(info.frame_generation) mode_epoch=\(info.mode_epoch) sha256=\(digest)\n", stderr)
    }

    func submit(_ record: InputRecord, currentMode: InputDisplayMode?) -> InputHostChannel.OwnerDisposition {
        guard endpoint != 0 else { return .fatal(3) }
        var event = od_input_event_v1()
        event.abi_version = vmhost_input_abi_version_v1()
        event.struct_size = 64
        switch record {
        case .focus(gained: true): return .discard
        case .focus(gained: false):
            event.kind = 4
            lastSubmittedAbsoluteEpoch = nil
        case .usage(let usage):
            event.kind = usage.page == InputUsagePage.keyboard ? 1 : (usage.page == InputUsagePage.button ? 3 : 0)
            event.usage_page = usage.page
            event.usage = usage.id
            event.value = usage.down ? 1 : 0
            if usage.page == InputUsagePage.button && usage.down {
                guard let lastSubmittedAbsoluteEpoch, let currentMode,
                      lastSubmittedAbsoluteEpoch == currentMode.modeChangeCount else { return .discard }
                event.mode_epoch = lastSubmittedAbsoluteEpoch
            }
        case .motion(let motion):
            // A v2 PAN record is rejected whole, including any absolute component.
            if motion.pan != 0 { unsupported += 1; return .discard }
            event.kind = 2
            event.wheel = motion.wheel
            if motion.absValid {
                guard let currentMode, currentMode.modeChangeCount == motion.modeChangeCount,
                      motion.absX <= 32_767, motion.absY <= 32_767 else {
                    staleAbsolute += 1
                    if motion.wheel == 0 { return .discard }
                    break
                }
                event.flags = 1
                event.mode_epoch = motion.modeChangeCount
                event.abs_x = UInt16(motion.absX)
                event.abs_y = UInt16(motion.absY)
            }
        }
        let status = od_input_submit_v1(endpoint, &event)
        if status == 0 {
            accepted += 1
            if case .motion(let motion) = record, motion.absValid,
               motion.pan == 0, currentMode?.modeChangeCount == motion.modeChangeCount {
                lastSubmittedAbsoluteEpoch = motion.modeChangeCount
            }
            if case .focus(gained: false) = record { lastSubmittedAbsoluteEpoch = nil; focusLostAccepted += 1 }
            if case .usage(let usage) = record, usage.page == InputUsagePage.button, usage.down { lastSubmittedAbsoluteEpoch = nil }
            if case .motion(let motion) = record, motion.pan == 0 { wheelAcceptedSum += Int64(motion.wheel) }
            return .accepted
        }
        if status == 5 { queueFullRetries += 1; return .retry }
        if status == 4 { absent += 1; return .discard }
        if status == 6 { unsupported += 1; return .discard }
        if status == 7 {
            staleAbsolute += 1
            if case .motion(var stale) = record, stale.absValid, stale.wheel != 0, stale.pan == 0 {
                stale.modeChangeCount = 0
                stale.absX = 0; stale.absY = 0; stale.absWidth = 0; stale.absHeight = 0; stale.absValid = false
                return submit(.motion(stale), currentMode: currentModeSnapshot())
            }
            return .discard
        }
        return .fatal(status)
    }

    func serviceSafePoint() -> Bool {
        guard machine != 0 else { return false }
        var result = od_input_run_result_v1()
        result.abi_version = vmhost_input_abi_version_v1()
        result.struct_size = vmhost_input_run_result_size_v1()
        let status = od_input_machine_run_v1(machine, 1024, &result)
        if status != 0 { fputs("od-vmhost: input-owner safe-point status=\(status)\n", stderr); return false }
        return true
    }

    func close() {
        guard machine != 0 else { return }
        if endpoint != 0 {
            var attempts = 0
            var unbound = false
            while attempts < 256 {
                let status = od_input_unbind_v1(endpoint)
                if status == 0 { endpoint = 0; unbound = true; break }
                if status == 3 { endpoint = 0; break }
                if status != 5 { fputs("od-vmhost: input-owner unbind status=\(status)\n", stderr); break }
                attempts += 1
                guard serviceSafePoint() else { break }
            }
            endpoint = 0
            fputs("od-vmhost: input-owner endpoint_unbound=\(unbound)\n", stderr)
        }
        let status = od_input_machine_destroy_v1(machine)
        if status != 0 { fputs("od-vmhost: input-owner destroy status=\(status)\n", stderr) }
        machine = 0
        fputs("od-vmhost: input-owner summary accepted=\(accepted) focus_lost=\(focusLostAccepted) queue_full_retry=\(queueFullRetries) stale_abs=\(staleAbsolute) wheel_accepted=\(wheelAcceptedSum) unsupported=\(unsupported) absent=\(absent)\n", stderr)
    }

    private func primeBoundedQueue() throws {
        // Explicit smoke-only setup: fill the real bounded C endpoint with balanced keyboard edges so the next socket record
        // deterministically observes QUEUE_FULL and must be retried unchanged after a board safe point.
        for usage in UInt16(0x04)...UInt16(0x83) {
            for down in [true, false] {
                var event = od_input_event_v1()
                event.abi_version = vmhost_input_abi_version_v1(); event.struct_size = 64
                event.kind = 1; event.usage_page = 7; event.usage = usage; event.value = down ? 1 : 0
                try check(od_input_submit_v1(endpoint, &event), "prime queue")
            }
        }
        fputs("od-vmhost: input-owner test queue primed to capacity\n", stderr)
    }

    private func check(_ status: UInt32, _ operation: String) throws {
        guard status == 0 else { throw InputChannelHostError.setup("\(operation) ABI status \(status)") }
    }
}

enum InputOwnerSmoke {
    static func run(_ options: InputOwnerSmokeOptions) throws -> Int32 {
        guard options.inputFD >= 0 else { return VMHostExitStatus.usage }
        let owner = FirmwareInputOwner()
        var channel: InputHostChannel?
        do {
            try owner.start(imagePath: options.imagePath, withXHCI: options.withXHCI, primeQueueFull: options.primeQueueFull)
            if let frameFD = options.frameFD {
                defer { Darwin.close(frameFD) }
                try owner.publishFrame(on: frameFD)
            }
            channel = try InputHostChannel(fd: options.inputFD, protocolVersion: 2,
                                           rejectPanRecordsBeforeQueueMerge: true)
            defer { owner.close() }
            var closedSince: UInt64?
            while true {
                var descriptor = pollfd(fd: channel?.fd ?? -1, events: channel?.pollEvents ?? 0, revents: 0)
                let ready = Darwin.poll(&descriptor, 1, 10)
                if ready < 0 && errno != EINTR { throw InputChannelHostError.setup("poll errno \(errno)") }
                channel?.service(revents: descriptor.revents, nowNs: DispatchTime.now().uptimeNanoseconds,
                                 mode: { owner.currentModeSnapshot() })
                channel?.drainToOwner(mode: { owner.currentModeSnapshot() }, submit: owner.submit, serviceOwner: owner.serviceSafePoint)
                if channel?.isOpen == false {
                    if closedSince == nil { closedSince = DispatchTime.now().uptimeNanoseconds }
                    if channel?.queue.count == 0 { break }
                    if DispatchTime.now().uptimeNanoseconds - (closedSince ?? 0) > 5_000_000_000 {
                        throw InputChannelHostError.setup("timed out draining input after EOF")
                    }
                }
            }
            fputs("od-vmhost: input-owner socket summary vmhost_stale_abs=\(channel?.staleV2AbsoluteRecords ?? 0) vmhost_pan_rejected=\(channel?.rejectedV2PanRecords ?? 0) guest_delivery=0\n", stderr)
            owner.close()
            return VMHostExitStatus.ok
        } catch {
            channel?.closeChannel(reason: "headless owner smoke failed")
            owner.close()
            fputs("od-vmhost: input-owner smoke: \(error)\n", stderr)
            return VMHostExitStatus.failed
        }
    }
}
