import Foundation
import ODHostABI

/// Owns the lifetime and direct C ABI operations of one firmware-backed input machine.
/// Probe-specific expectations and protocol policy stay with the smoke that uses this owner.
final class FirmwareMachineOwner {
    private let destroyOperation: (od_input_machine_handle_v1) -> UInt32
    private(set) var machine: od_input_machine_handle_v1 = 0
    private(set) var endpoint: od_input_endpoint_handle_v1 = 0

    init(destroyOperation: @escaping (od_input_machine_handle_v1) -> UInt32 = { od_input_machine_destroy_v1($0) }) {
        self.destroyOperation = destroyOperation
    }

    var isCreated: Bool { machine != 0 }
    var isBound: Bool { endpoint != 0 }

    func create(imagePath: String, withXHCI: Bool) throws {
        guard machine == 0 else { throw FirmwareMachineOwnerError.state("machine already created") }
        guard od_input_abi_version() == vmhost_input_abi_version_v1(),
              od_input_abi_capabilities() & vmhost_input_required_capabilities_v1() == vmhost_input_required_capabilities_v1() else {
            throw FirmwareMachineOwnerError.abi("input ABI version/capability mismatch")
        }
        var image = try Data(contentsOf: URL(fileURLWithPath: imagePath), options: [.mappedIfSafe])
        guard image.count <= 4 * 1024 * 1024 else { throw FirmwareMachineOwnerError.state("firmware image exceeds input ABI fixed size") }
        if image.count < 4 * 1024 * 1024 { image.append(contentsOf: repeatElement(0, count: 4 * 1024 * 1024 - image.count)) }
        var config = od_input_machine_config_v1()
        config.abi_version = vmhost_input_abi_version_v1()
        config.struct_size = vmhost_input_machine_config_size_v1()
        config.flags = withXHCI ? vmhost_input_flag_xhci_v1() : 0
        config.reserved = 0
        var created: od_input_machine_handle_v1 = 0
        let status = image.withUnsafeBytes { bytes in
            od_input_machine_create_v1(bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, &config, &created)
        }
        try check(status, "machine_create")
        machine = created
    }

    func bind() throws {
        guard machine != 0, endpoint == 0 else { throw FirmwareMachineOwnerError.state("bind requires one unbound machine") }
        var bound: od_input_endpoint_handle_v1 = 0
        try check(od_input_bind_v1(machine, &bound), "bind")
        endpoint = bound
    }

    @discardableResult
    func run(instructions: UInt64) throws -> od_input_run_result_v1 {
        guard machine != 0 else { throw FirmwareMachineOwnerError.state("run without machine") }
        var result = od_input_run_result_v1()
        result.abi_version = vmhost_input_abi_version_v1()
        result.struct_size = vmhost_input_run_result_size_v1()
        try check(od_input_machine_run_v1(machine, instructions, &result), "machine_run")
        return result
    }

    func displaySnapshot() throws -> od_input_display_info_v1 {
        guard machine != 0 else { throw FirmwareMachineOwnerError.state("display snapshot without machine") }
        var info = od_input_display_info_v1()
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        try check(od_input_machine_display_v1(machine, &info), "display_snapshot")
        return info
    }

    func copyFrame() throws -> (info: od_input_display_info_v1, bytes: [UInt8]) {
        var info = try displaySnapshot()
        let (count, overflow) = Int(info.stride).multipliedReportingOverflow(by: Int(info.height))
        guard !overflow, count > 0 else { throw FirmwareMachineOwnerError.state("invalid frame dimensions") }
        var bytes = [UInt8](repeating: 0, count: count)
        var copied = od_input_display_info_v1()
        copied.abi_version = vmhost_input_abi_version_v1()
        copied.struct_size = vmhost_input_display_info_size_v1()
        let status = bytes.withUnsafeMutableBufferPointer { buffer in
            od_input_machine_read_frame_v1(machine, buffer.baseAddress, buffer.count, &copied)
        }
        try check(status, "frame_copy")
        guard copied.flags == info.flags, copied.width == info.width, copied.height == info.height,
              copied.stride == info.stride, copied.format == info.format, copied.mode_epoch == info.mode_epoch,
              copied.frame_generation == info.frame_generation else {
            throw FirmwareMachineOwnerError.state("frame metadata changed during copy")
        }
        info = copied
        return (info, bytes)
    }

    func submit(_ event: inout od_input_event_v1) throws -> UInt32 {
        guard endpoint != 0 else { throw FirmwareMachineOwnerError.state("submit without bound endpoint") }
        return od_input_submit_v1(endpoint, &event)
    }

    /// One unbind attempt. QUEUE_BUSY is returned to the lifecycle owner for bounded safe-point retry.
    func unbindStatus() -> UInt32 {
        guard endpoint != 0 else { return UInt32(OD_INPUT_STATUS_OK_V1) }
        let status = od_input_unbind_v1(endpoint)
        if status == UInt32(OD_INPUT_STATUS_OK_V1) || status == 3 { endpoint = 0 }
        return status
    }

    func unbind() throws {
        guard endpoint != 0 else { return }
        let status = unbindStatus()
        try check(status, "unbind")
    }

    func destroy() throws {
        guard machine != 0 else { return }
        try check(destroyOperation(machine), "machine_destroy")
        machine = 0
        endpoint = 0
    }

    func readFrame(into destination: UnsafeMutablePointer<UInt8>, length: Int,
                   info: inout od_input_display_info_v1) -> UInt32 {
        guard machine != 0, length >= 0 else { return UInt32(OD_INPUT_STATUS_INVALID_ARGUMENT_V1) }
        info.abi_version = vmhost_input_abi_version_v1()
        info.struct_size = vmhost_input_display_info_size_v1()
        return od_input_machine_read_frame_v1(machine, destination, length, &info)
    }

    private func check(_ status: UInt32, _ operation: String) throws {
        guard status == UInt32(OD_INPUT_STATUS_OK_V1) else {
            throw FirmwareMachineOwnerError.abi("\(operation) failed with status \(status)")
        }
    }
}

enum FirmwareMachineOwnerError: Error, CustomStringConvertible {
    case abi(String)
    case state(String)

    var description: String {
        switch self {
        case .abi(let detail): return "firmware machine owner ABI: \(detail)"
        case .state(let detail): return "firmware machine owner: \(detail)"
        }
    }
}
