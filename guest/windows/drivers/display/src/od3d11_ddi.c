#include "od3d11_ddi.h"

int _fltused = 0;

#define OD3D11_PRIVATE_MAGIC 0x3144444fu
#define OD3D11_KIND_TARGET 1u
#define OD3D11_KIND_VERTICES 2u
#define OD3D11_KIND_VERTEX_SHADER 3u
#define OD3D11_KIND_PIXEL_SHADER 4u
#define OD3D11_KIND_VIEW 5u

typedef struct {
    uint32_t magic;
    uint32_t kind;
    ODGX_HANDLE handle;
    uint32_t width;
    uint32_t height;
} OD3D11_DDI_OBJECT;

typedef struct {
    OD3D11_DEVICE core;
    D3D10DDI_HRTCORELAYER runtime_core;
    PFND3D10DDI_SETERROR_CB set_error;
    ODGX_HANDLE bound_vertices;
    ODGX_HANDLE bound_vs;
    ODGX_HANDLE bound_ps;
    uint32_t bound_stride;
    uint32_t bound_offset;
    uint32_t topology_valid;
} OD3D11_DDI_DEVICE;

static void od3d11_zero(void *memory, SIZE_T bytes)
{
    BYTE *out = (BYTE *)memory;
    SIZE_T i;
    for (i = 0; i < bytes; ++i) out[i] = 0;
}

static OD3D11_DDI_DEVICE *od3d11_device(D3D10DDI_HDEVICE handle)
{
    return (OD3D11_DDI_DEVICE *)handle.pDrvPrivate;
}

static OD3D11_DDI_OBJECT *od3d11_object(void *private_data)
{
    OD3D11_DDI_OBJECT *object = (OD3D11_DDI_OBJECT *)private_data;
    return object != NULL && object->magic == OD3D11_PRIVATE_MAGIC
               ? object : NULL;
}

static HRESULT od3d11_hresult(ODGX_STATUS status)
{
    switch (status) {
    case ODGX_OK: return S_OK;
    case ODGX_BAD_ARGUMENT: return E_INVALIDARG;
    case ODGX_BAD_OBJECT: return E_INVALIDARG;
    case ODGX_NO_MEMORY: return E_OUTOFMEMORY;
    case ODGX_UNSUPPORTED: return E_NOTIMPL;
    case ODGX_TIMEOUT: return DXGI_ERROR_DEVICE_HUNG;
    case ODGX_DEVICE_LOST: return DXGI_ERROR_DEVICE_REMOVED;
    default: return E_FAIL;
    }
}

static void od3d11_error(OD3D11_DDI_DEVICE *device, ODGX_STATUS status)
{
    if (device != NULL && device->set_error != NULL && status != ODGX_OK) {
        device->set_error(device->runtime_core, od3d11_hresult(status));
    }
}

static OD3D11_DDI_OBJECT *od3d11_initialize_object(void *private_data,
                                                   uint32_t kind)
{
    OD3D11_DDI_OBJECT *object = (OD3D11_DDI_OBJECT *)private_data;
    if (object == NULL) return NULL;
    object->magic = OD3D11_PRIVATE_MAGIC;
    object->kind = kind;
    object->handle = (ODGX_HANDLE){0u, 0u};
    object->width = 0u;
    object->height = 0u;
    return object;
}

static SIZE_T APIENTRY od3d11_calc_private_resource_size(
    D3D10DDI_HDEVICE handle, CONST D3D11DDIARG_CREATERESOURCE *args)
{
    (void)handle;
    (void)args;
    return sizeof(OD3D11_DDI_OBJECT);
}

static VOID APIENTRY od3d11_create_resource(
    D3D10DDI_HDEVICE handle, CONST D3D11DDIARG_CREATERESOURCE *args,
    D3D10DDI_HRESOURCE resource, D3D10DDI_HRTRESOURCE runtime_resource)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_initialize_object(
        resource.pDrvPrivate, 0u);
    ODGX_STATUS status = ODGX_UNSUPPORTED;
    (void)runtime_resource;
    if (device == NULL || object == NULL || args == NULL) {
        od3d11_error(device, ODGX_BAD_ARGUMENT);
        return;
    }
    if (args->ResourceDimension == D3D10DDIRESOURCE_TEXTURE2D &&
        args->Format == DXGI_FORMAT_R8G8B8A8_UNORM &&
        args->SampleDesc.Count == 1u && args->SampleDesc.Quality == 0u &&
        args->MipLevels == 1u && args->ArraySize == 1u &&
        args->pMipInfoList != NULL && args->pInitialDataUP == NULL &&
        args->MapFlags == 0u && args->MiscFlags == 0u &&
        args->BindFlags == D3D10_DDI_BIND_RENDER_TARGET &&
        args->Usage == D3D10_DDI_USAGE_DEFAULT) {
        object->kind = OD3D11_KIND_TARGET;
        status = Od3D11CreateTarget(&device->core,
                                    args->pMipInfoList[0].TexelWidth,
                                    args->pMipInfoList[0].TexelHeight,
                                    &object->handle);
        object->width = args->pMipInfoList[0].TexelWidth;
        object->height = args->pMipInfoList[0].TexelHeight;
    } else if (args->ResourceDimension == D3D10DDIRESOURCE_BUFFER &&
               args->Format == DXGI_FORMAT_UNKNOWN &&
               args->Usage == D3D10_DDI_USAGE_IMMUTABLE &&
               args->MapFlags == 0u && args->MiscFlags == 0u &&
               args->BindFlags == D3D10_DDI_BIND_VERTEX_BUFFER &&
               args->pInitialDataUP != NULL &&
               args->pInitialDataUP[0].pSysMem != NULL &&
               args->pMipInfoList != NULL &&
               args->pMipInfoList[0].TexelWidth == 36u &&
               args->ByteStride == 0u) {
        object->kind = OD3D11_KIND_VERTICES;
        status = Od3D11CreateVertices(&device->core,
                                      args->pInitialDataUP[0].pSysMem,
                                      36u, &object->handle);
    }
    if (status != ODGX_OK) object->magic = 0u;
    od3d11_error(device, status);
}

static VOID APIENTRY od3d11_destroy_resource(D3D10DDI_HDEVICE handle,
                                              D3D10DDI_HRESOURCE resource)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_object(resource.pDrvPrivate);
    ODGX_STATUS status;
    if (device == NULL || object == NULL) {
        od3d11_error(device, ODGX_BAD_OBJECT);
        return;
    }
    status = object->handle.id == 0u ? ODGX_OK
                                     : Od3D11DestroyResource(&device->core,
                                                            object->handle);
    if (object->kind == OD3D11_KIND_VERTICES &&
        object->handle.id == device->bound_vertices.id &&
        object->handle.epoch == device->bound_vertices.epoch) {
        device->bound_vertices = (ODGX_HANDLE){0u, 0u};
        device->bound_stride = 0u;
        device->bound_offset = 0u;
    }
    object->magic = 0u;
    od3d11_error(device, status);
}

static SIZE_T APIENTRY od3d11_calc_private_rtv_size(
    D3D10DDI_HDEVICE handle, CONST D3D10DDIARG_CREATERENDERTARGETVIEW *args)
{
    (void)handle;
    (void)args;
    return sizeof(OD3D11_DDI_OBJECT);
}

static VOID APIENTRY od3d11_create_rtv(
    D3D10DDI_HDEVICE handle, CONST D3D10DDIARG_CREATERENDERTARGETVIEW *args,
    D3D10DDI_HRENDERTARGETVIEW view, D3D10DDI_HRTRENDERTARGETVIEW runtime_view)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *resource;
    OD3D11_DDI_OBJECT *object = od3d11_initialize_object(
        view.pDrvPrivate, OD3D11_KIND_VIEW);
    ODGX_STATUS status;
    (void)runtime_view;
    if (device == NULL || args == NULL || object == NULL) {
        od3d11_error(device, ODGX_BAD_ARGUMENT);
        return;
    }
    resource = od3d11_object(args->hDrvResource.pDrvPrivate);
    if (resource == NULL || resource->kind != OD3D11_KIND_TARGET ||
        args->Format != DXGI_FORMAT_R8G8B8A8_UNORM ||
        args->ResourceDimension != D3D10DDIRESOURCE_TEXTURE2D ||
        args->Tex2D.MipSlice != 0u || args->Tex2D.FirstArraySlice != 0u ||
        args->Tex2D.ArraySize != 1u) {
        od3d11_error(device, ODGX_UNSUPPORTED);
        return;
    }
    status = Od3D11CreateRenderTargetView(&device->core, resource->handle,
                                          &object->handle);
    object->width = resource->width;
    object->height = resource->height;
    if (status != ODGX_OK) object->magic = 0u;
    od3d11_error(device, status);
}

static VOID APIENTRY od3d11_destroy_rtv(D3D10DDI_HDEVICE handle,
                                         D3D10DDI_HRENDERTARGETVIEW view)
{
    OD3D11_DDI_OBJECT *object = od3d11_object(view.pDrvPrivate);
    (void)handle;
    if (object != NULL) object->magic = 0u;
}

static VOID APIENTRY od3d11_clear_rtv(D3D10DDI_HDEVICE handle,
                                      D3D10DDI_HRENDERTARGETVIEW view,
                                      FLOAT color[4])
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_object(view.pDrvPrivate);
    ODGX_STATUS status = object != NULL && object->kind == OD3D11_KIND_VIEW
        ? Od3D11ClearRenderTargetView(&device->core, object->handle, color)
        : ODGX_BAD_OBJECT;
    od3d11_error(device, status);
}

static SIZE_T APIENTRY od3d11_calc_private_shader_size(
    D3D10DDI_HDEVICE handle, CONST UINT *tokens,
    CONST D3D10DDIARG_STAGE_IO_SIGNATURES *signatures)
{
    (void)handle;
    (void)tokens;
    (void)signatures;
    return sizeof(OD3D11_DDI_OBJECT);
}

static void od3d11_create_shader(D3D10DDI_HDEVICE handle, CONST UINT *tokens,
                                 D3D10DDI_HSHADER shader, uint32_t operation,
                                 uint32_t kind)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_initialize_object(
        shader.pDrvPrivate, kind);
    ODGX_STATUS status;
    if (device == NULL || object == NULL || tokens == NULL || tokens[1] < 3u ||
        tokens[1] > ODGX_MAX_SHADER_BYTES / sizeof(UINT)) {
        od3d11_error(device, ODGX_BAD_ARGUMENT);
        return;
    }
    status = Od3D11CreateShader(&device->core, operation, tokens,
                                tokens[1] * sizeof(UINT), &object->handle);
    od3d11_error(device, status);
}

static VOID APIENTRY od3d11_create_vs(
    D3D10DDI_HDEVICE handle, CONST UINT *tokens, D3D10DDI_HSHADER shader,
    D3D10DDI_HRTSHADER runtime_shader,
    CONST D3D10DDIARG_STAGE_IO_SIGNATURES *signatures)
{
    (void)runtime_shader;
    (void)signatures;
    od3d11_create_shader(handle, tokens, shader, ODGX_OP_VERTEX_SHADER,
                         OD3D11_KIND_VERTEX_SHADER);
}

static VOID APIENTRY od3d11_create_ps(
    D3D10DDI_HDEVICE handle, CONST UINT *tokens, D3D10DDI_HSHADER shader,
    D3D10DDI_HRTSHADER runtime_shader,
    CONST D3D10DDIARG_STAGE_IO_SIGNATURES *signatures)
{
    (void)runtime_shader;
    (void)signatures;
    od3d11_create_shader(handle, tokens, shader, ODGX_OP_PIXEL_SHADER,
                         OD3D11_KIND_PIXEL_SHADER);
}

static VOID APIENTRY od3d11_destroy_shader(D3D10DDI_HDEVICE handle,
                                            D3D10DDI_HSHADER shader)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_object(shader.pDrvPrivate);
    ODGX_STATUS status = object == NULL ? ODGX_BAD_OBJECT
        : Od3D11DestroyResource(&device->core, object->handle);
    if (object != NULL && object->kind == OD3D11_KIND_VERTEX_SHADER &&
        object->handle.id == device->bound_vs.id &&
        object->handle.epoch == device->bound_vs.epoch) {
        device->bound_vs = (ODGX_HANDLE){0u, 0u};
    }
    if (object != NULL && object->kind == OD3D11_KIND_PIXEL_SHADER &&
        object->handle.id == device->bound_ps.id &&
        object->handle.epoch == device->bound_ps.epoch) {
        device->bound_ps = (ODGX_HANDLE){0u, 0u};
    }
    if (object != NULL) object->magic = 0u;
    od3d11_error(device, status);
}

static VOID APIENTRY od3d11_set_vertex_buffers(
    D3D10DDI_HDEVICE handle, UINT start_slot, UINT count,
    CONST D3D10DDI_HRESOURCE *resources, CONST UINT *strides,
    CONST UINT *offsets)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object;
    ODGX_STATUS status;
    if (device == NULL || start_slot != 0u || count != 1u ||
        resources == NULL || strides == NULL || offsets == NULL) {
        if (device != NULL) {
            device->bound_vertices = (ODGX_HANDLE){0u, 0u};
            device->bound_stride = 0u;
            device->bound_offset = 0u;
        }
        od3d11_error(device, ODGX_UNSUPPORTED);
        return;
    }
    object = od3d11_object(resources[0].pDrvPrivate);
    if (object == NULL || object->kind != OD3D11_KIND_VERTICES) {
        device->bound_vertices = (ODGX_HANDLE){0u, 0u};
        device->bound_stride = 0u;
        device->bound_offset = 0u;
        od3d11_error(device, ODGX_BAD_OBJECT);
        return;
    }
    status = Od3D11BindVertexBuffer(&device->core, object->handle,
                                    strides[0], offsets[0]);
    device->bound_vertices = object->handle;
    device->bound_stride = strides[0];
    device->bound_offset = offsets[0];
    if (status != ODGX_OK) {
        device->bound_vertices = (ODGX_HANDLE){0u, 0u};
        device->bound_stride = 0u;
        device->bound_offset = 0u;
    }
    od3d11_error(device, status);
}

static void od3d11_bind_shader(D3D10DDI_HDEVICE handle, D3D10DDI_HSHADER shader,
                               uint32_t kind)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    OD3D11_DDI_OBJECT *object = od3d11_object(shader.pDrvPrivate);
    ODGX_STATUS status;
    ODGX_HANDLE current = {0u, 0u};
    ODGX_HANDLE *bound;
    if (device == NULL) {
        od3d11_error(device, ODGX_BAD_OBJECT);
        return;
    }
    bound = kind == OD3D11_KIND_VERTEX_SHADER
                ? &device->bound_vs : &device->bound_ps;
    if (kind == OD3D11_KIND_VERTEX_SHADER)
        current = device->core.vertex_shader;
    else if (kind == OD3D11_KIND_PIXEL_SHADER)
        current = device->core.pixel_shader;
    if (object == NULL || object->kind != kind ||
        (kind != OD3D11_KIND_VERTEX_SHADER &&
         kind != OD3D11_KIND_PIXEL_SHADER) || object->handle.id == 0u ||
        current.id == 0u || object->handle.id != current.id ||
        object->handle.epoch != current.epoch) {
        *bound = (ODGX_HANDLE){0u, 0u};
        od3d11_error(device, ODGX_BAD_OBJECT);
        return;
    }
    if (kind == OD3D11_KIND_VERTEX_SHADER) device->bound_vs = object->handle;
    else device->bound_ps = object->handle;
    if (device->bound_vs.id != 0u && device->bound_ps.id != 0u) {
        status = Od3D11BindShaders(&device->core, device->bound_vs,
                                   device->bound_ps);
        od3d11_error(device, status);
    }
}

static VOID APIENTRY od3d11_set_vs(D3D10DDI_HDEVICE handle,
                                    D3D10DDI_HSHADER shader)
{
    od3d11_bind_shader(handle, shader, OD3D11_KIND_VERTEX_SHADER);
}

static VOID APIENTRY od3d11_set_ps(D3D10DDI_HDEVICE handle,
                                    D3D10DDI_HSHADER shader)
{
    od3d11_bind_shader(handle, shader, OD3D11_KIND_PIXEL_SHADER);
}

static VOID APIENTRY od3d11_set_topology(D3D10DDI_HDEVICE handle,
                                          D3D10_DDI_PRIMITIVE_TOPOLOGY topology)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    if (device == NULL) return;
    device->topology_valid =
        topology == D3D10_DDI_PRIMITIVE_TOPOLOGY_TRIANGLELIST ? 1u : 0u;
    if (device->topology_valid == 0u) {
        od3d11_error(device, ODGX_UNSUPPORTED);
    }
}

static VOID APIENTRY od3d11_draw(D3D10DDI_HDEVICE handle, UINT vertex_count,
                                  UINT start_vertex)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    ODGX_STATUS status;
    if (device == NULL || device->bound_vertices.id == 0u ||
        device->bound_vs.id == 0u || device->bound_ps.id == 0u ||
        device->bound_stride != 12u || device->bound_offset != 0u ||
        device->topology_valid == 0u) {
        od3d11_error(device, ODGX_BAD_STATE);
        return;
    }
    status = Od3D11BindVertexBuffer(&device->core, device->bound_vertices,
                                    device->bound_stride, device->bound_offset);
    if (status == ODGX_OK) {
        status = Od3D11BindShaders(&device->core, device->bound_vs,
                                   device->bound_ps);
    }
    if (status == ODGX_OK) status = Od3D11Draw(&device->core, vertex_count,
                                               start_vertex);
    od3d11_error(device, status);
}

static HRESULT APIENTRY od3d11_present(DXGI_DDI_ARG_PRESENT *args)
{
    D3D10DDI_HDEVICE device_handle;
    D3D10DDI_HRESOURCE resource_handle;
    OD3D11_DDI_DEVICE *device;
    OD3D11_DDI_OBJECT *object;
    ODGX_STATUS status;
    if (args == NULL) return E_INVALIDARG;
    device_handle.pDrvPrivate = (void *)(uintptr_t)args->hDevice;
    resource_handle.pDrvPrivate = (void *)(uintptr_t)args->hSurfaceToPresent;
    device = od3d11_device(device_handle);
    object = od3d11_object(resource_handle.pDrvPrivate);
    if (device == NULL || object == NULL || object->kind != OD3D11_KIND_TARGET ||
        args->SrcSubResourceIndex != 0u || args->hDstResource != 0u) {
        od3d11_error(device, ODGX_UNSUPPORTED);
        return E_NOTIMPL;
    }
    status = Od3D11Present(&device->core, object->handle);
    od3d11_error(device, status);
    return od3d11_hresult(status);
}

static VOID APIENTRY od3d11_destroy_device(D3D10DDI_HDEVICE handle)
{
    OD3D11_DDI_DEVICE *device = od3d11_device(handle);
    ODGX_STATUS status;
    if (device == NULL) return;
    status = Od3D11Destroy(&device->core);
    od3d11_error(device, status);
    device->set_error = NULL;
    od3d11_zero(&device->runtime_core, sizeof(device->runtime_core));
}

static void od3d11_init_device_funcs(D3D11DDI_DEVICEFUNCS *funcs)
{
    BYTE *out = (BYTE *)funcs;
    SIZE_T i;
    for (i = 0; i < sizeof(*funcs); ++i) out[i] = 0;
    funcs->pfnDraw = od3d11_draw;
    funcs->pfnIaSetVertexBuffers = od3d11_set_vertex_buffers;
    funcs->pfnIaSetTopology = od3d11_set_topology;
    funcs->pfnVsSetShader = od3d11_set_vs;
    funcs->pfnPsSetShader = od3d11_set_ps;
    funcs->pfnClearRenderTargetView = od3d11_clear_rtv;
    funcs->pfnCalcPrivateResourceSize = od3d11_calc_private_resource_size;
    funcs->pfnCreateResource = od3d11_create_resource;
    funcs->pfnDestroyResource = od3d11_destroy_resource;
    funcs->pfnCalcPrivateRenderTargetViewSize = od3d11_calc_private_rtv_size;
    funcs->pfnCreateRenderTargetView = od3d11_create_rtv;
    funcs->pfnDestroyRenderTargetView = od3d11_destroy_rtv;
    funcs->pfnCalcPrivateShaderSize = od3d11_calc_private_shader_size;
    funcs->pfnCreateVertexShader = od3d11_create_vs;
    funcs->pfnCreatePixelShader = od3d11_create_ps;
    funcs->pfnDestroyShader = od3d11_destroy_shader;
    funcs->pfnDestroyDevice = od3d11_destroy_device;
}

__declspec(dllexport) SIZE_T APIENTRY Od3D11TestCalcPrivateDeviceSize(void)
{
    return sizeof(OD3D11_DDI_DEVICE);
}

__declspec(dllexport) HRESULT APIENTRY Od3D11TestCreateDevice(
    D3D10DDIARG_CREATEDEVICE *args, void *context,
    OD3D11_DISPATCH dispatch, uint32_t initial_epoch)
{
    OD3D11_DDI_DEVICE *device;
    D3D11DDI_DEVICEFUNCS *device_funcs;
    DXGI_DDI_BASE_FUNCTIONS *dxgi_funcs;
    ODGX_STATUS status;
    if (args == NULL || args->Interface != D3D11_0_DDI_INTERFACE_VERSION ||
        args->p11DeviceFuncs == NULL ||
        args->DXGIBaseDDI.pDXGIDDIBaseFunctions == NULL ||
        args->hDrvDevice.pDrvPrivate == NULL || dispatch == NULL ||
        args->p11UMCallbacks == NULL ||
        args->p11UMCallbacks->pfnSetErrorCb == NULL || initial_epoch == 0u) {
        return E_INVALIDARG;
    }
    device = (OD3D11_DDI_DEVICE *)args->hDrvDevice.pDrvPrivate;
    od3d11_zero(device, sizeof(*device));
    device->runtime_core = args->hRTCoreLayer;
    device->set_error = args->p11UMCallbacks->pfnSetErrorCb;
    device_funcs = args->p11DeviceFuncs;
    dxgi_funcs = args->DXGIBaseDDI.pDXGIDDIBaseFunctions;
    od3d11_init_device_funcs(device_funcs);
    od3d11_zero(dxgi_funcs, sizeof(*dxgi_funcs));
    dxgi_funcs->pfnPresent = od3d11_present;
    status = Od3D11Init(&device->core, dispatch, context, initial_epoch);
    if (status != ODGX_OK) {
        od3d11_error(device, status);
        return od3d11_hresult(status);
    }
    return S_OK;
}
