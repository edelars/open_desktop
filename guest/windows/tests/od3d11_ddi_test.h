#ifndef OD3D11_DDI_TEST_H
#define OD3D11_DDI_TEST_H

#include <stdint.h>
#include "../drivers/display/src/od3d11.h"

typedef struct {
    uint32_t status;
    uint32_t rejected_status;
} OD3D11_DDI_TEST_RESULT;

typedef union {
    uintptr_t alignment;
    uint8_t bytes[64];
} OD3D11_DDI_TEST_PRIVATE_STORAGE;

typedef struct {
    OD3D11_DDI_TEST_PRIVATE_STORAGE stale_view;
    OD3D11_DDI_TEST_PRIVATE_STORAGE stale_vertices;
    OD3D11_DDI_TEST_PRIVATE_STORAGE stale_pixel_shader;
    const void *replacement_vertices;
    uint32_t replacement_vertex_bytes;
    const void *replacement_pixel_tokens;
    uint32_t replacement_pixel_token_bytes;
    uint32_t stale_view_valid;
} OD3D11_DDI_TEST_RECOVERY;

enum {
    OD3D11_DDI_TEST_NORMAL = 0,
    OD3D11_DDI_TEST_EXPECT_REMOVAL = 1,
    OD3D11_DDI_TEST_CHECK_STALE_VIEW = 2,
    OD3D11_DDI_TEST_RECREATE_IMMUTABLE = 3
};

/* WDK-independent declaration for the C bus bridge. */
int Od3D11DdiTestRun(OD3D11_DISPATCH dispatch, void *context,
                     uint32_t initial_epoch, const void *vertices,
                     uint32_t vertex_bytes, const void *vertex_tokens,
                     uint32_t vertex_token_bytes, const void *pixel_tokens,
                     uint32_t pixel_token_bytes,
                     OD3D11_DDI_TEST_RESULT *result);
int Od3D11DdiTestRunRecovery(OD3D11_DISPATCH dispatch, void *context,
                             uint32_t initial_epoch, const void *vertices,
                             uint32_t vertex_bytes, const void *vertex_tokens,
                             uint32_t vertex_token_bytes, const void *pixel_tokens,
                             uint32_t pixel_token_bytes, uint32_t mode,
                             OD3D11_DDI_TEST_RECOVERY *recovery,
                             OD3D11_DDI_TEST_RESULT *result);

#endif
