#ifndef OPEN_DESKTOP_INPUT_ABI_V1_H
#define OPEN_DESKTOP_INPUT_ABI_V1_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Independent opt-in ABI for one firmware-backed machine and its ordered
 * host-input endpoint. This does not extend host/session/display ABI v1 or
 * either input socket protocol. Contract: docs/specs/INPUT_HOST_ABI_V1.md. */
#define OD_INPUT_ABI_VERSION_V1 UINT32_C(0x00010000)
#define OD_INPUT_CAP_HID_EVENT_QUEUE_V1 (UINT64_C(1) << 0)
#define OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1 (UINT64_C(1) << 1)
#define OD_INPUT_FIRMWARE_IMAGE_BYTES_V1 UINT64_C(0x00400000)

#define OD_INPUT_MACHINE_CONFIG_SIZE_V1 16
#define OD_INPUT_RUN_RESULT_SIZE_V1 32
#define OD_INPUT_DISPLAY_INFO_SIZE_V1 48
#define OD_INPUT_EVENT_SIZE_V1 64
#define OD_INPUT_ENDPOINT_INFO_SIZE_V1 24

/* Functions return uint32_t status values; values are fixed and never reused. */
#define OD_INPUT_STATUS_OK_V1 0
#define OD_INPUT_STATUS_INVALID_ARGUMENT_V1 1
#define OD_INPUT_STATUS_ABI_MISMATCH_V1 2
#define OD_INPUT_STATUS_INVALID_HANDLE_V1 3
#define OD_INPUT_STATUS_DEVICE_NOT_PRESENT_V1 4
#define OD_INPUT_STATUS_QUEUE_FULL_V1 5
#define OD_INPUT_STATUS_UNSUPPORTED_EVENT_V1 6
#define OD_INPUT_STATUS_STALE_EVENT_V1 7
#define OD_INPUT_STATUS_BUSY_V1 8
#define OD_INPUT_STATUS_INTERNAL_ERROR_V1 9

/* Owner token and subordinate endpoint token are opaque, distinct, process-
 * local uint64_t identifiers. They are not pointers. Zero is invalid. */
typedef uint64_t od_input_machine_handle_v1;
typedef uint64_t od_input_endpoint_handle_v1;

/* The input ABI machine uses FirmwareBoardConfig defaults (display enabled,
 * one vCPU, default RAM and clocks). Set the only supported option to attach
 * xHCI/HID; the wrapper also enables PCI ECAM as required by that board. */
#define OD_INPUT_MACHINE_FLAG_XHCI_V1 UINT32_C(1)
typedef struct od_input_machine_config_v1 {
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t flags;
    uint32_t reserved;
} od_input_machine_config_v1;

/* Run outcome is data, not a host-call status. */
#define OD_INPUT_RUN_BUDGET_EXHAUSTED_V1 UINT32_C(1)
#define OD_INPUT_RUN_STOPPED_V1 UINT32_C(2)
#define OD_INPUT_RUN_HALTED_V1 UINT32_C(3)
#define OD_INPUT_RUN_SHUTDOWN_V1 UINT32_C(4)
#define OD_INPUT_RUN_REJECTED_V1 UINT32_C(5)
#define OD_INPUT_RUN_INTEGRATION_ERROR_V1 UINT32_C(6)
#define OD_INPUT_RUN_UNSUPPORTED_INSTRUCTION_V1 UINT32_C(7)
#define OD_INPUT_RUN_ARCHITECTURAL_FAULT_V1 UINT32_C(8)
#define OD_INPUT_RUN_BACKEND_ERROR_V1 UINT32_C(9)
#define OD_INPUT_RUN_PORT_IO_ERROR_V1 UINT32_C(10)

/* size 32, align 8: abi_version 0, struct_size 4, outcome 8, reserved 12,
 * retired 16, quanta 24. Caller initializes headers and reserved=0. */
typedef struct od_input_run_result_v1 {
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t outcome;
    uint32_t reserved;
    uint64_t retired;
    uint64_t quanta;
} od_input_run_result_v1;

#define OD_INPUT_DISPLAY_FLAG_ACTIVE_V1 UINT32_C(1)

/* size 48, align 8: abi_version 0, struct_size 4, flags 8, width 12,
 * height 16, stride 20, format 24, reserved 28, mode_epoch 32,
 * frame_generation 40. Caller initializes headers and reserved=0. */
typedef struct od_input_display_info_v1 {
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t flags;
    uint32_t width;
    uint32_t height;
    uint32_t stride;
    uint32_t format;
    uint32_t reserved;
    uint64_t mode_epoch;
    uint64_t frame_generation;
} od_input_display_info_v1;

/* size 64, align 8; offsets are specified in INPUT_HOST_ABI_V1.md §3.1. */
typedef struct od_input_event_v1 {
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t kind;
    uint32_t flags;
    uint64_t mode_epoch;
    uint16_t usage_page;
    uint16_t usage;
    uint32_t value;
    uint16_t abs_x;
    uint16_t abs_y;
    int32_t wheel;
    int32_t pan;
    uint32_t reserved[5];
} od_input_event_v1;

/* size 24, align 8; offsets are specified in INPUT_HOST_ABI_V1.md §3.2. */
typedef struct od_input_endpoint_info_v1 {
    uint32_t abi_version;
    uint32_t struct_size;
    uint32_t flags;
    uint32_t reserved;
    uint64_t current_mode_epoch;
} od_input_endpoint_info_v1;

#if defined(__cplusplus)
#define OD_INPUT_STATIC_ASSERT(condition, message) static_assert(condition, message)
#define OD_INPUT_ALIGNOF(type) alignof(type)
#else
#define OD_INPUT_STATIC_ASSERT(condition, message) _Static_assert(condition, message)
#define OD_INPUT_ALIGNOF(type) _Alignof(type)
#endif
OD_INPUT_STATIC_ASSERT(sizeof(od_input_event_v1) == 64, "input event v1 size");
OD_INPUT_STATIC_ASSERT(OD_INPUT_ALIGNOF(od_input_event_v1) == 8, "input event v1 alignment");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, abi_version) == 0, "event version offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, struct_size) == 4, "event size offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, kind) == 8, "event kind offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, flags) == 12, "event flags offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, mode_epoch) == 16, "event mode epoch offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, usage_page) == 24, "event usage page offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, usage) == 26, "event usage offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, value) == 28, "event value offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, abs_x) == 32, "event absolute x offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, abs_y) == 34, "event absolute y offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, wheel) == 36, "event wheel offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, pan) == 40, "event pan offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_event_v1, reserved) == 44, "event reserved offset");
OD_INPUT_STATIC_ASSERT(sizeof(od_input_machine_config_v1) == 16, "machine config v1 size");
OD_INPUT_STATIC_ASSERT(OD_INPUT_ALIGNOF(od_input_machine_config_v1) == 4, "machine config v1 alignment");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_machine_config_v1, abi_version) == 0, "machine config version offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_machine_config_v1, struct_size) == 4, "machine config size offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_machine_config_v1, flags) == 8, "machine config flags offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_machine_config_v1, reserved) == 12, "machine config reserved offset");
OD_INPUT_STATIC_ASSERT(sizeof(od_input_run_result_v1) == 32, "run result v1 size");
OD_INPUT_STATIC_ASSERT(OD_INPUT_ALIGNOF(od_input_run_result_v1) == 8, "run result v1 alignment");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, abi_version) == 0, "run version offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, struct_size) == 4, "run size offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, outcome) == 8, "run outcome offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, reserved) == 12, "run reserved offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, retired) == 16, "run retired offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_run_result_v1, quanta) == 24, "run quanta offset");
OD_INPUT_STATIC_ASSERT(sizeof(od_input_display_info_v1) == 48, "display info v1 size");
OD_INPUT_STATIC_ASSERT(OD_INPUT_ALIGNOF(od_input_display_info_v1) == 8, "display info v1 alignment");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, abi_version) == 0, "display version offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, struct_size) == 4, "display size offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, flags) == 8, "display flags offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, width) == 12, "display width offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, height) == 16, "display height offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, stride) == 20, "display stride offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, format) == 24, "display format offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, reserved) == 28, "display reserved offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, mode_epoch) == 32, "display epoch offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_display_info_v1, frame_generation) == 40, "display generation offset");
OD_INPUT_STATIC_ASSERT(sizeof(od_input_endpoint_info_v1) == 24, "endpoint info v1 size");
OD_INPUT_STATIC_ASSERT(OD_INPUT_ALIGNOF(od_input_endpoint_info_v1) == 8, "endpoint info v1 alignment");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_endpoint_info_v1, abi_version) == 0, "endpoint version offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_endpoint_info_v1, struct_size) == 4, "endpoint size offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_endpoint_info_v1, flags) == 8, "endpoint flags offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_endpoint_info_v1, reserved) == 12, "endpoint reserved offset");
OD_INPUT_STATIC_ASSERT(offsetof(od_input_endpoint_info_v1, current_mode_epoch) == 16,
                       "endpoint epoch offset");
#undef OD_INPUT_ALIGNOF
#undef OD_INPUT_STATIC_ASSERT

#define OD_INPUT_EVENT_KEY_V1 UINT32_C(1)
#define OD_INPUT_EVENT_POINTER_MOTION_V1 UINT32_C(2)
#define OD_INPUT_EVENT_BUTTON_V1 UINT32_C(3)
#define OD_INPUT_EVENT_FOCUS_LOST_V1 UINT32_C(4)
#define OD_INPUT_EVENT_FLAG_ABS_VALID_V1 UINT32_C(1)

#define OD_INPUT_ENDPOINT_FLAG_HID_DEVICE_PRESENT_V1 UINT32_C(1)
#define OD_INPUT_ENDPOINT_FLAG_DISPLAY_MODE_ACTIVE_V1 UINT32_C(2)

/* ABI version and capabilities are independent of all other ABI/protocol IDs. */
uint32_t od_input_abi_version(void);
uint64_t od_input_abi_capabilities(void);

/* Creates exactly one LoadedFirmwareBoard from the supplied fixed-size
 * firmware image and default board config plus config->flags. The caller sets
 * *out_machine to zero. Success transfers one owner token; only its creating
 * thread may use it. */
uint32_t od_input_machine_create_v1(const uint8_t *firmware_image,
                                    size_t firmware_image_len,
                                    const od_input_machine_config_v1 *config,
                                    od_input_machine_handle_v1 *out_machine);

/* Runs at most instruction_budget guest instructions and services host input
 * at board safe points. Outcome is written only on OK. Same owner thread. */
uint32_t od_input_machine_run_v1(od_input_machine_handle_v1 machine,
                                 uint64_t instruction_budget,
                                 od_input_run_result_v1 *out_result);

/* Read-only mode/epoch/generation snapshot from this exact board. Output is
 * written only on OK. Same owner thread. */
uint32_t od_input_machine_display_v1(od_input_machine_handle_v1 machine,
                                     od_input_display_info_v1 *out_display);

/* Copies one current primary-display frame from this same owner. frame_capacity MUST equal the active
 * stride*height byte count. On any non-OK result, neither frame_buffer nor out_display is modified. */
uint32_t od_input_machine_read_frame_v1(od_input_machine_handle_v1 machine,
                                        uint8_t *frame_buffer,
                                        size_t frame_capacity,
                                        od_input_display_info_v1 *out_display);

/* Invalidates the owner and subordinate endpoint. Does not promise guest-side
 * focus release while destroying the machine. Same owner thread. */
uint32_t od_input_machine_destroy_v1(od_input_machine_handle_v1 machine);

/* Binds the sole ordered endpoint to this machine. Caller sets *out_endpoint
 * to zero; binding does not create or configure devices. */
uint32_t od_input_bind_v1(od_input_machine_handle_v1 machine,
                          od_input_endpoint_handle_v1 *out_endpoint);

/* Caller initializes the exact ABI header and reserved=0. Output fields are
 * written only on OK; absent xHCI/HID is reported by clearing its flag. */
uint32_t od_input_endpoint_get_info_v1(od_input_endpoint_handle_v1 endpoint,
                                   od_input_endpoint_info_v1 *out_info);

/* Copies one exact-size event before accepting it into the bounded owner FIFO.
 * On non-OK, machine input state is unchanged. */
uint32_t od_input_submit_v1(od_input_endpoint_handle_v1 endpoint,
                           const od_input_event_v1 *event);

/* Graceful focus release and endpoint invalidation. QUEUE_FULL leaves the
 * endpoint live for retry. Does not stop or destroy the machine. */
uint32_t od_input_unbind_v1(od_input_endpoint_handle_v1 endpoint);

#ifdef __cplusplus
}
#endif

#endif /* OPEN_DESKTOP_INPUT_ABI_V1_H */
