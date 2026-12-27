#ifndef OD_DISPLAY_RESIZE_H
#define OD_DISPLAY_RESIZE_H

#include <stdint.h>

#define OD_RESIZE_MAGIC 0x5352444fu /* ODRS */
#define OD_RESIZE_VERSION 1u
#define OD_RESIZE_QUERY 1u
#define OD_RESIZE_DECLINE 2u
#define OD_RESIZE_FAIL 3u
#define OD_RESIZE_UNSUPPORTED 4u
#define OD_RESIZE_RESULT_NONE 0u
#define OD_RESIZE_RESULT_PENDING 1u
#define OD_RESIZE_RESULT_ACCEPTED 0u
#define OD_RESIZE_RESULT_STALE 1u

typedef struct OD_RESIZE_ESCAPE {
    uint32_t magic;
    uint32_t size;
    uint32_t version;
    uint32_t operation;
    uint32_t result;
    uint32_t reserved;
    uint64_t sequence;
    uint32_t width;
    uint32_t height;
} OD_RESIZE_ESCAPE;

#if defined(__cplusplus)
static_assert(sizeof(OD_RESIZE_ESCAPE) == 40, "OD_RESIZE_ESCAPE ABI size");
#else
_Static_assert(sizeof(OD_RESIZE_ESCAPE) == 40, "OD_RESIZE_ESCAPE ABI size");
#endif

#endif
