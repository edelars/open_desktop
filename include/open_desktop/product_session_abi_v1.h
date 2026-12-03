#ifndef OPEN_DESKTOP_PRODUCT_SESSION_ABI_V1_H
#define OPEN_DESKTOP_PRODUCT_SESSION_ABI_V1_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
#define OD_PRODUCT_SESSION_ABI_VERSION_V1 UINT32_C(0x00010000)
#define OD_PRODUCT_SESSION_CAP_WINDOWS_UNIFIED_V1 UINT64_C(1)
#define OD_PRODUCT_SESSION_CAP_PREPARED_TOOLS_V1 UINT64_C(2)
#define OD_PRODUCT_SESSION_CONFIG_SIZE_V1 UINT32_C(40)
#define OD_PRODUCT_SESSION_QUANTUM_RESULT_SIZE_V1 UINT32_C(24)
#define OD_PRODUCT_SESSION_PROFILE_WINDOWS_UNIFIED_V1 UINT32_C(1)
#define OD_PRODUCT_SESSION_FIRMWARE_BYTES_V1 UINT64_C(4194304)
#define OD_PRODUCT_SESSION_MAX_QUANTUM_BUDGET_V1 UINT64_C(65536)
#define OD_PRODUCT_SESSION_OK_V1 UINT32_C(0)
#define OD_PRODUCT_SESSION_INVALID_ARGUMENT_V1 UINT32_C(1)
#define OD_PRODUCT_SESSION_UNSUPPORTED_HOST_V1 UINT32_C(2)
#define OD_PRODUCT_SESSION_INVALID_HANDLE_V1 UINT32_C(3)
#define OD_PRODUCT_SESSION_BUSY_V1 UINT32_C(4)
#define OD_PRODUCT_SESSION_HANDLE_EXHAUSTED_V1 UINT32_C(5)
#define OD_PRODUCT_SESSION_INVALID_FIRMWARE_V1 UINT32_C(6)
#define OD_PRODUCT_SESSION_MACHINE_ERROR_V1 UINT32_C(7)
#define OD_PRODUCT_SESSION_INVALID_STATE_V1 UINT32_C(8)
#define OD_PRODUCT_SESSION_QUANTUM_BUDGET_EXHAUSTED_V1 UINT32_C(1)
#define OD_PRODUCT_SESSION_QUANTUM_STOPPED_V1 UINT32_C(2)
#define OD_PRODUCT_SESSION_QUANTUM_HALTED_V1 UINT32_C(3)
#define OD_PRODUCT_SESSION_QUANTUM_SHUTDOWN_V1 UINT32_C(4)
#define OD_PRODUCT_SESSION_QUANTUM_RESET_REQUESTED_V1 UINT32_C(5)
#define OD_PRODUCT_SESSION_QUANTUM_GUEST_FAILED_V1 UINT32_C(6)
typedef struct od_product_session_config_v1 {
    uint32_t struct_size, flags, profile, vcpu_count;
    uint64_t ram_bytes, rtc_base_unix_seconds, reserved0;
} od_product_session_config_v1;
typedef struct od_product_session_quantum_result_v1 {
    uint32_t struct_size, outcome;
    uint64_t instructions_retired, virtual_ns;
} od_product_session_quantum_result_v1;
/* All ranges must be live, aligned, and mutually disjoint; outputs are exclusive
 * throughout each call. Firmware is synchronously copied. On success create
 * consumes the prepared media handle and publishes the session handle; on safe
 * refusal media is unchanged. A zero media handle means no tools disk.
 * Sessions are process-local, must not be used after fork, and require destroy.
 * STOP may race a quantum; concurrent quantum or destroy returns BUSY.
 * See docs/specs/PRODUCT_SESSION_HOST_ABI_V1.md for the full contract. */
uint32_t od_product_session_abi_version(void);
uint64_t od_product_session_abi_capabilities_v1(void);
uint32_t od_product_session_create_v1(const od_product_session_config_v1 *, const uint8_t *, uint64_t, uint64_t *, uint64_t *);
uint32_t od_product_session_run_quantum_v1(uint64_t, uint64_t, od_product_session_quantum_result_v1 *);
uint32_t od_product_session_request_stop_v1(uint64_t);
uint32_t od_product_session_destroy_v1(uint64_t);
#ifdef __cplusplus
}
#endif
#endif
