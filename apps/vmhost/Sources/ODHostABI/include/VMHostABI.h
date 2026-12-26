/* Header of the target ODHostABI (apps/Package.swift) and bridging header of the direct `xcrun swiftc` builds. The includes are
 * relative to this file so that both work without -I flags: the engine ABI is in include/open_desktop/ (repository root), the
 * atomic shim is the one header of the target ODAtomics (not copied). */
#include "../../../../../include/open_desktop/host_abi.h"
#include "../../../../../include/open_desktop/session_abi_v1.h"
#include "../../../../../include/open_desktop/display_abi_v1.h"
#include "../../../../../include/open_desktop/storage_abi_v1.h"
#include "../../../../../include/open_desktop/agent_abi_v1.h"
#include "../../../../../include/open_desktop/input_abi_v1.h"
#include "../../../../../include/open_desktop/tools_media_abi_v1.h"
#include "../../../../../include/open_desktop/product_session_abi_v1.h"
#include "../../../../macos/Sources/ODAtomics/include/FrameTransportAtomics.h"
#include <fcntl.h>
#include <sys/mman.h>

static inline uint32_t vmhost_tools_media_abi_version_v1(void) { return OD_TOOLS_MEDIA_ABI_VERSION_V1; }
static inline uint32_t vmhost_tools_media_metadata_size_v1(void) { return OD_TOOLS_MEDIA_METADATA_SIZE_V1; }
static inline uint32_t vmhost_tools_media_ok_v1(void) { return OD_TOOLS_MEDIA_OK_V1; }

/* Copies the catalog pin from the loaded main executable, never from its pathname. */
int vmhost_copy_catalog_pin(uint8_t out_pin[32]);
/* Bounded parser over a readable mapping; does not establish trust in input bytes. */
int vmhost_copy_catalog_pin_from_image(const uint8_t *image, size_t length, uint8_t out_pin[32]);

/*
 * S11-23 profile-32 fixture evidence. This is intentionally declared only in
 * the VMHost-private bridging header: it is not part of any public host ABI
 * and cannot inspect arbitrary guest RAM. The Rust entry point refuses every
 * profile except the CLI-gated agent probe and reads only its fixed records.
 */
typedef struct od_stage11_agent_probe_snapshot {
    uint32_t evidence_flags;
    uint16_t capabilities_selected_version;
    uint16_t capabilities_reserved;
    uint32_t capabilities_enabled_bits;
    uint32_t capabilities_max_payload;
    uint32_t capabilities_time_sync_period_s;
    uint32_t time_sync_reason;
    uint32_t time_sync_reserved;
    uint32_t time_sync_ack_status;
    uint32_t time_sync_ack_reserved;
    uint32_t shutdown_timeout_ms;
    uint64_t capabilities_host_session_id;
    int64_t time_sync_utc_ns;
    uint64_t time_sync_mono_ns;
    int64_t time_sync_ack_offset_ns;
} od_stage11_agent_probe_snapshot;

uint32_t od_display_session_stage11_agent_probe_snapshot_for_test(
    od_display_session *session,
    od_stage11_agent_probe_snapshot *out_snapshot);

typedef struct od_graphics_lab_display od_graphics_lab_display;
typedef struct od_graphics_lab_trace_v1 {
    uint32_t scene;
    uint32_t epoch;
    uint32_t draw_fence;
    uint32_t present_fence;
    uint64_t event_value;
} od_graphics_lab_trace_v1;
int32_t od_graphics_lab_display_begin_v1(uint32_t scene, od_graphics_lab_display **owner,
    od_display_mode *mode, od_graphics_lab_trace_v1 *trace);
int32_t od_graphics_lab_display_begin_gated_v1(uint32_t scene, int32_t gate_fd,
    od_graphics_lab_display **owner, od_display_mode *mode, od_graphics_lab_trace_v1 *trace);
uint32_t od_graphics_lab_display_read_v1(od_graphics_lab_display *owner, uint8_t *pixels,
    size_t len, od_display_frame_info *info);
void od_graphics_lab_display_destroy_v1(od_graphics_lab_display *owner);

static inline uint32_t vmhost_session_abi_version_v1(void) {
    return OD_SESSION_ABI_VERSION_V1;
}

static inline uint64_t vmhost_session_required_capabilities_v1(void) {
    return OD_SESSION_CAP_S0_09_SAME_CODE_V1;
}

/* Swift does not import function-like UINT32_C macros: expose them as functions. */
static inline uint32_t vmhost_storage_abi_version_v1(void) {
    return OD_STORAGE_ABI_VERSION_V1;
}

static inline uint32_t vmhost_display_abi_version_v1(void) {
    return OD_DISPLAY_ABI_VERSION_V1;
}

static inline uint32_t vmhost_display_abi_version_v2(void) {
    return OD_DISPLAY_ABI_VERSION_V2;
}

static inline uint32_t vmhost_display_cursor_flag_enabled(void) {
    return OD_DISPLAY_CURSOR_FLAG_ENABLED;
}

static inline uint32_t vmhost_display_mode_flag_active(void) {
    return OD_DISPLAY_MODE_FLAG_ACTIVE;
}

static inline uint32_t vmhost_display_mode_flag_has_frame(void) {
    return OD_DISPLAY_MODE_FLAG_HAS_FRAME;
}

static inline uint32_t vmhost_input_abi_version_v1(void) { return OD_INPUT_ABI_VERSION_V1; }
static inline uint32_t vmhost_input_machine_config_size_v1(void) { return OD_INPUT_MACHINE_CONFIG_SIZE_V1; }
static inline uint32_t vmhost_input_run_result_size_v1(void) { return OD_INPUT_RUN_RESULT_SIZE_V1; }
static inline uint32_t vmhost_input_display_info_size_v1(void) { return OD_INPUT_DISPLAY_INFO_SIZE_V1; }
static inline uint32_t vmhost_input_endpoint_info_size_v1(void) { return OD_INPUT_ENDPOINT_INFO_SIZE_V1; }
static inline uint32_t vmhost_input_flag_xhci_v1(void) { return OD_INPUT_MACHINE_FLAG_XHCI_V1; }
static inline uint64_t vmhost_input_required_capabilities_v1(void) {
    return OD_INPUT_CAP_HID_EVENT_QUEUE_V1 | OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1;
}

/* shm_open is variadic and unavailable to Swift: exclusive create, mode 0600 (FRAME_TRANSPORT_V1.md 2.2). */
static inline int vmhost_shm_create_excl(const char *name) {
    return shm_open(name, O_RDWR | O_CREAT | O_EXCL, 0600);
}

/* Isolated S10B graphics laboratory ABI. Exposed only to the opt-in VMHost build. */
typedef struct od_graphics_lab_report_v1 {
    uint32_t width;
    uint32_t height;
    uint32_t epoch;
    uint32_t target_fence;
    uint32_t zero_present_fence;
    uint32_t clear_fence;
    uint32_t present_fence;
    uint32_t repeat_present_fence;
    uint32_t destroy_fence;
    uint64_t event_value;
    uint32_t event_completed;
    uint32_t ack_count;
    uint32_t image_hidden;
    uint64_t output_bytes;
    uint8_t device_name[128];
} od_graphics_lab_report_v1;
int32_t od_graphics_lab_run_v1(uint32_t width, uint32_t height, uint32_t rgba,
    uint8_t *output, size_t output_len, od_graphics_lab_report_v1 *report);
