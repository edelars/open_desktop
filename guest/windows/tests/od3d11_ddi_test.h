#ifndef OD3D11_DDI_TEST_H
#define OD3D11_DDI_TEST_H

#include <stdint.h>
#include "../drivers/display/src/od3d11.h"

typedef struct {
    uint32_t status;
    uint32_t rejected_status;
} OD3D11_DDI_TEST_RESULT;

/* WDK-independent declaration for the C bus bridge. */
int Od3D11DdiTestRun(OD3D11_DISPATCH dispatch, void *context,
                     uint32_t initial_epoch, const void *vertices,
                     uint32_t vertex_bytes, const void *vertex_tokens,
                     uint32_t vertex_token_bytes, const void *pixel_tokens,
                     uint32_t pixel_token_bytes,
                     OD3D11_DDI_TEST_RESULT *result);

#endif
