#ifndef OD3D11_H
#define OD3D11_H

#include "odgx.h"

#ifdef __cplusplus
extern "C" {
#endif

/* UMD-to-KMD boundary. The callback owns transport and dispatches one
 * pointer-free ODGX_REQUEST plus an optional copied input payload. It must not
 * expose MMIO mappings or kernel pointers to the UMD. Payload is NULL for
 * scalar commands and PRESENT. */
typedef int (*OD3D11_DISPATCH)(void *context, ODGX_REQUEST *request,
                               const void *payload);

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
