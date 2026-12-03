#ifndef OPEN_DESKTOP_TOOLS_MEDIA_ABI_V1_H
#define OPEN_DESKTOP_TOOLS_MEDIA_ABI_V1_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OD_TOOLS_MEDIA_ABI_VERSION_V1 UINT32_C(0x00010000)
#define OD_TOOLS_MEDIA_METADATA_SIZE_V1 UINT32_C(288)
#define OD_TOOLS_MEDIA_MAX_RELEASE_BYTES_V1 UINT32_C(128)
#define OD_TOOLS_MEDIA_MAX_IMAGE_BYTES_V1 UINT64_C(134217728)
#define OD_TOOLS_MEDIA_BLOCK_BYTES_V1 UINT32_C(512)
#define OD_TOOLS_MEDIA_OK_V1 UINT32_C(0)
#define OD_TOOLS_MEDIA_INVALID_ARGUMENT_V1 UINT32_C(1)
#define OD_TOOLS_MEDIA_IO_ERROR_V1 UINT32_C(2)
#define OD_TOOLS_MEDIA_NOT_READ_ONLY_V1 UINT32_C(3)
#define OD_TOOLS_MEDIA_NOT_REGULAR_FILE_V1 UINT32_C(4)
#define OD_TOOLS_MEDIA_TOO_LARGE_V1 UINT32_C(5)
#define OD_TOOLS_MEDIA_INVALID_IMAGE_V1 UINT32_C(6)
#define OD_TOOLS_MEDIA_IMAGE_HASH_MISMATCH_V1 UINT32_C(7)
#define OD_TOOLS_MEDIA_SIZE_MISMATCH_V1 UINT32_C(8)
#define OD_TOOLS_MEDIA_BUSY_V1 UINT32_C(9)
#define OD_TOOLS_MEDIA_INVALID_HANDLE_V1 UINT32_C(10)
#define OD_TOOLS_MEDIA_HANDLE_EXHAUSTED_V1 UINT32_C(11)

typedef struct od_tools_media_metadata_v1 {
    uint32_t struct_size;
    uint32_t flags;
    uint64_t image_size_bytes;
    uint32_t release_len;
    uint32_t reserved0;
    uint8_t release[128];
    uint8_t image_sha256[32];
    uint8_t clipboard_bridge_sha256[32];
    uint8_t guest_agent_sha256[32];
    uint8_t installer_sha256[32];
    uint8_t reserved1[8];
} od_tools_media_metadata_v1;

/* Caller supplies trusted metadata and borrows a read-only FD; this does not
 * authenticate the publisher or authorize attachment. Pointers must be live,
 * aligned, nonoverlapping and stable throughout the call. On valid pointer
 * ranges, prepare zeros out_handle on failure. Handles are process-local,
 * single-owner tokens; release exactly once. See TOOLS_MEDIA_HOST_ABI_V1.md. */
uint32_t od_tools_media_abi_version(void);
uint32_t od_tools_media_prepare_v1(int32_t source_fd,
                                   const od_tools_media_metadata_v1 *metadata,
                                   uint64_t *out_handle);
uint32_t od_tools_media_release_v1(uint64_t handle);

#ifdef __cplusplus
}
#endif
#endif
