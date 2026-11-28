/* Header of the target ODHostABI (apps/Package.swift) and bridging header of the direct `xcrun swiftc` builds. The includes are
 * relative to this file so that both work without -I flags: the engine ABI is in include/open_desktop/ (repository root), the
 * atomic shim is the one header of the target ODAtomics (not copied). */
#include "../../../../../include/open_desktop/host_abi.h"
#include "../../../../../include/open_desktop/session_abi_v1.h"
#include "../../../../../include/open_desktop/display_abi_v1.h"
#include "../../../../../include/open_desktop/storage_abi_v1.h"
#include "../../../../../include/open_desktop/agent_abi_v1.h"
#include "../../../../../include/open_desktop/input_abi_v1.h"
#include "../../../../macos/Sources/ODAtomics/include/FrameTransportAtomics.h"
#include <fcntl.h>
#include <sys/mman.h>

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
