#ifndef OD3D11_H
#define OD3D11_H

#include "odgx.h"

#ifdef __cplusplus
extern "C" {
#endif

/* UMD-to-KMD transport. A complete confirmed reply returns exactly
 * ODGX_PACKET_REPLY_BYTES. Zero means there is no confirmed answer; the KMD may
 * have processed the packet before reply publication failed. The result is
 * unknown, so callers must not retry. Device status is carried in the reply.
 * The opaque transport owns authorization and exposes no MMIO or kernel pointer. */
typedef uint32_t (*OD3D11_DISPATCH)(void *opaque, const uint8_t *input,
                                    uint32_t input_bytes, uint8_t *output,
                                    uint32_t output_capacity);

typedef struct {
    void *context;
    OD3D11_DISPATCH dispatch;
    uint32_t initialized;
    uint32_t epoch;
    ODGX_HANDLE target;
    ODGX_HANDLE vertices;
    ODGX_HANDLE vertex_shader;
    ODGX_HANDLE pixel_shader;
    uint32_t width;
    uint32_t height;
    ODGX_HANDLE bound_vertices;
    ODGX_HANDLE bound_vertex_shader;
    ODGX_HANDLE bound_pixel_shader;
    uint32_t in_call;
    uint32_t next_call_id;
    uint32_t last_fence;
    uint32_t transport_failed;
    uint8_t packet_buffer[ODGX_PACKET_MAX_BYTES];
} OD3D11_DEVICE;

/* Init opens the KMD-owned session. Reset advances its epoch and invalidates
 * all resource handles. Destroy issues DESTROY for live resources and clears
 * local state; transport/session ownership is closed by the KMD bridge. */
ODGX_STATUS Od3D11Init(OD3D11_DEVICE *device, OD3D11_DISPATCH dispatch,
                       void *context, uint32_t initial_epoch);
ODGX_STATUS Od3D11Reset(OD3D11_DEVICE *device);
ODGX_STATUS Od3D11Destroy(OD3D11_DEVICE *device);

ODGX_STATUS Od3D11CreateTarget(OD3D11_DEVICE *device, uint32_t width,
                               uint32_t height, ODGX_HANDLE *target);
ODGX_STATUS Od3D11CreateVertices(OD3D11_DEVICE *device, const void *bytes,
                                 uint32_t byte_count, ODGX_HANDLE *vertices);
ODGX_STATUS Od3D11CreateShader(OD3D11_DEVICE *device, uint32_t operation,
                               const void *tokens, uint32_t byte_count,
                               ODGX_HANDLE *shader);
ODGX_STATUS Od3D11CreateRenderTargetView(OD3D11_DEVICE *device,
                                         ODGX_HANDLE target,
                                         ODGX_HANDLE *view);
ODGX_STATUS Od3D11ClearRenderTargetView(OD3D11_DEVICE *device,
                                        ODGX_HANDLE view,
                                        const float color[4]);
ODGX_STATUS Od3D11BindVertexBuffer(OD3D11_DEVICE *device,
                                   ODGX_HANDLE vertices, uint32_t stride,
                                   uint32_t offset);
ODGX_STATUS Od3D11BindShaders(OD3D11_DEVICE *device, ODGX_HANDLE vertex_shader,
                              ODGX_HANDLE pixel_shader);
ODGX_STATUS Od3D11Draw(OD3D11_DEVICE *device, uint32_t vertex_count,
                       uint32_t start_vertex);
ODGX_STATUS Od3D11Present(OD3D11_DEVICE *device, ODGX_HANDLE target);
ODGX_STATUS Od3D11DestroyResource(OD3D11_DEVICE *device,
                                  ODGX_HANDLE resource);

#ifdef __cplusplus
}
#endif
#endif
