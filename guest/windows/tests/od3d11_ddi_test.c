#include <stdint.h>
#include "../drivers/display/src/od3d11_ddi.h"
#include "../drivers/display/src/odgx_packet.h"
#include "od3d11_ddi_test.h"

typedef struct {
    OD3D11_DISPATCH dispatch;
    void *context;
    uint32_t dispatch_calls;
    uint32_t completed_packets;
    uint32_t failed_transports;
    uint32_t invalid_transport_sizes;
    uint32_t validation_checks;
    uint32_t error_calls;
    HRESULT last_error;
} OD3D11_DDI_TEST_CONTEXT;

static uint32_t APIENTRY od3d11_test_dispatch(void *opaque,
                                              const uint8_t *input,
                                              uint32_t input_bytes,
                                              uint8_t *output,
                                              uint32_t output_capacity)
{
    OD3D11_DDI_TEST_CONTEXT *test = (OD3D11_DDI_TEST_CONTEXT *)opaque;
    uint32_t reply_bytes;
    ++test->dispatch_calls;
    reply_bytes = test->dispatch(test->context, input, input_bytes, output,
                                 output_capacity);
    if (reply_bytes == ODGX_PACKET_REPLY_BYTES) {
        ++test->completed_packets;
    } else if (reply_bytes == 0u) {
        ++test->failed_transports;
    } else {
        ++test->invalid_transport_sizes;
    }
    return reply_bytes;
}

static VOID APIENTRY od3d11_test_set_error(D3D10DDI_HRTCORELAYER handle,
                                           HRESULT error)
{
    OD3D11_DDI_TEST_CONTEXT *test =
        (OD3D11_DDI_TEST_CONTEXT *)handle.handle;
    ++test->error_calls;
    test->last_error = error;
}

static int od3d11_test_rejected(OD3D11_DDI_TEST_CONTEXT *test,
                                uint32_t calls_before,
                                uint32_t errors_before)
{
    ++test->validation_checks;
    return test->dispatch_calls == calls_before &&
           test->error_calls == errors_before + 1u &&
           test->last_error != S_OK;
}

static void od3d11_test_zero(void *memory, SIZE_T bytes)
{
    BYTE *out = (BYTE *)memory;
    SIZE_T i;
    for (i = 0; i < bytes; ++i) out[i] = 0;
}

static int od3d11_ddi_test_run(OD3D11_DISPATCH dispatch, void *context,
                               uint32_t initial_epoch, const void *vertices,
                               uint32_t vertex_bytes, const void *vertex_tokens,
                               uint32_t vertex_token_bytes, const void *pixel_tokens,
                               uint32_t pixel_token_bytes, uint32_t test_mode,
                               OD3D11_DDI_TEST_RECOVERY *recovery,
                               OD3D11_DDI_TEST_RESULT *result)
{
    D3D11DDI_DEVICEFUNCS funcs = {0};
    DXGI_DDI_BASE_FUNCTIONS dxgi_funcs = {0};
    DXGI_DDI_BASE_ARGS dxgi_args = {0};
    D3D11DDI_CORELAYER_DEVICECALLBACKS callbacks = {0};
    D3D10DDIARG_CREATEDEVICE create_device = {0};
    D3D10DDI_HDEVICE device_handle = {0};
    D3D10DDI_HRESOURCE target_handle = {0};
    D3D10DDI_HRESOURCE vertex_handle = {0};
    D3D10DDI_HRESOURCE replacement_vertex_handle = {0};
    D3D10DDI_HRENDERTARGETVIEW view_handle = {0};
    D3D10DDI_HSHADER vs_handle = {0};
    D3D10DDI_HSHADER ps_handle = {0};
    D3D10DDI_HSHADER replacement_ps_handle = {0};
    D3D11DDIARG_CREATERESOURCE resource_args = {0};
    D3D10DDI_MIPINFO mip = {0};
    D3D10_DDIARG_SUBRESOURCE_UP initial = {0};
    D3D10DDIARG_CREATERENDERTARGETVIEW view_args = {0};
    DXGI_DDI_ARG_PRESENT present = {0};
    D3D11DDI_DEVICEFUNCS *device_funcs;
    OD3D11_DDI_TEST_CONTEXT test = {0};
    union { uintptr_t alignment; BYTE bytes[8192]; } device_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } rejected_target_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } target_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } vertex_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } replacement_vertex_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } view_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } vs_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } ps_storage;
    union { uintptr_t alignment; BYTE bytes[64]; } replacement_ps_storage;
    BYTE mutable_vertices[36];
    UINT vs_copy[ODGX_MAX_SHADER_BYTES / sizeof(UINT)];
    UINT ps_copy[ODGX_MAX_SHADER_BYTES / sizeof(UINT)];
    UINT token_index;
    UINT calls_before;
    UINT errors_before;
    FLOAT clear_color[4] = {25.0f / 255.0f, 25.0f / 255.0f,
                            112.0f / 255.0f, 1.0f};
    HRESULT status;
    SIZE_T device_bytes;
    uint32_t device_destroyed = 0u;

    if (result == NULL || dispatch == NULL || vertices == NULL ||
        vertex_bytes != 36u || vertex_tokens == NULL ||
        vertex_token_bytes == 0u || vertex_token_bytes % sizeof(UINT) != 0u ||
        pixel_tokens == NULL || pixel_token_bytes < 3u * sizeof(UINT) ||
        pixel_token_bytes > ODGX_MAX_SHADER_BYTES ||
        pixel_token_bytes % sizeof(UINT) != 0u || initial_epoch == 0u ||
        vertex_token_bytes < 3u * sizeof(UINT) ||
        vertex_token_bytes > ODGX_MAX_SHADER_BYTES ||
        vertex_token_bytes % sizeof(UINT) != 0u ||
        (test_mode == OD3D11_DDI_TEST_RECREATE_IMMUTABLE &&
         (recovery == NULL || recovery->replacement_vertices == NULL ||
          recovery->replacement_vertex_bytes != vertex_bytes ||
          recovery->replacement_pixel_tokens == NULL ||
          recovery->replacement_pixel_token_bytes != pixel_token_bytes))) {
        return -1;
    }
    result->status = (uint32_t)E_INVALIDARG;
    result->rejected_status = (uint32_t)S_OK;
    test.dispatch = dispatch;
    test.context = context;
    test.dispatch_calls = 0u;
    test.completed_packets = 0u;
    test.failed_transports = 0u;
    test.invalid_transport_sizes = 0u;
    test.validation_checks = 0u;
    test.error_calls = 0u;
    test.last_error = S_OK;

    device_bytes = Od3D11TestCalcPrivateDeviceSize();
    if (device_bytes == 0 || device_bytes > sizeof(device_storage.bytes)) return -2;
    callbacks.pfnSetErrorCb = od3d11_test_set_error;
    device_handle.pDrvPrivate = device_storage.bytes;
    dxgi_args.pDXGIDDIBaseFunctions = &dxgi_funcs;
    create_device.Interface = D3D11_0_DDI_INTERFACE_VERSION;
    create_device.p11DeviceFuncs = &funcs;
    create_device.DXGIBaseDDI = dxgi_args;
    create_device.hDrvDevice = device_handle;
    create_device.hRTCoreLayer.handle = &test;
    create_device.p11UMCallbacks = &callbacks;
    status = Od3D11TestCreateDevice(&create_device, &test,
                                    od3d11_test_dispatch, initial_epoch);
    if (status != S_OK) {
        result->status = (uint32_t)status;
        return -3;
    }
    device_funcs = create_device.p11DeviceFuncs;
    for (token_index = 0; token_index < vertex_bytes; ++token_index)
        mutable_vertices[token_index] = ((const BYTE *)vertices)[token_index];
    for (token_index = 0; token_index < vertex_token_bytes; ++token_index)
        ((BYTE *)vs_copy)[token_index] = ((const BYTE *)vertex_tokens)[token_index];
    for (token_index = 0; token_index < pixel_token_bytes; ++token_index)
        ((BYTE *)ps_copy)[token_index] = ((const BYTE *)pixel_tokens)[token_index];
    if (vs_copy[1] != vertex_token_bytes / sizeof(UINT) ||
        ps_copy[1] != pixel_token_bytes / sizeof(UINT)) goto failed;

    /* Initial data on a render target is unsupported and must not reach KMD. */
    od3d11_test_zero(&resource_args, sizeof(resource_args));
    mip.TexelWidth = 800u;
    mip.TexelHeight = 600u;
    mip.TexelDepth = 1u;
    resource_args.pMipInfoList = &mip;
    resource_args.pInitialDataUP = &initial;
    resource_args.ResourceDimension = D3D10DDIRESOURCE_TEXTURE2D;
    resource_args.Usage = D3D10_DDI_USAGE_DEFAULT;
    resource_args.BindFlags = D3D10_DDI_BIND_RENDER_TARGET;
    resource_args.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    resource_args.SampleDesc.Count = 1u;
    resource_args.MipLevels = 1u;
    resource_args.ArraySize = 1u;
    target_handle.pDrvPrivate = rejected_target_storage.bytes;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnCreateResource(device_handle, &resource_args,
                                    target_handle, (D3D10DDI_HRTRESOURCE){0});
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    test.last_error = S_OK;

    resource_args.pInitialDataUP = NULL;
    target_handle.pDrvPrivate = target_storage.bytes;
    device_funcs->pfnCreateResource(device_handle, &resource_args,
                                    target_handle, (D3D10DDI_HRTRESOURCE){0});
    if (test.last_error != S_OK) goto failed;

    od3d11_test_zero(&resource_args, sizeof(resource_args));
    mip.TexelWidth = 36u;
    mip.TexelHeight = 1u;
    mip.TexelDepth = 1u;
    initial.pSysMem = mutable_vertices;
    initial.SysMemPitch = 36u;
    resource_args.pMipInfoList = &mip;
    resource_args.pInitialDataUP = &initial;
    resource_args.ResourceDimension = D3D10DDIRESOURCE_BUFFER;
    resource_args.Usage = D3D10_DDI_USAGE_IMMUTABLE;
    resource_args.BindFlags = D3D10_DDI_BIND_VERTEX_BUFFER;
    resource_args.Format = DXGI_FORMAT_UNKNOWN;
    resource_args.MipLevels = 1u;
    resource_args.ArraySize = 1u;
    resource_args.ByteStride = 0u;
    vertex_handle.pDrvPrivate = vertex_storage.bytes;
    od3d11_test_zero(vertex_storage.bytes, sizeof(vertex_storage.bytes));
    device_funcs->pfnCreateResource(device_handle, &resource_args,
                                    vertex_handle, (D3D10DDI_HRTRESOURCE){0});
    if (test.last_error != S_OK) goto failed;

    vs_handle.pDrvPrivate = vs_storage.bytes;
    ps_handle.pDrvPrivate = ps_storage.bytes;
    od3d11_test_zero(vs_storage.bytes, sizeof(vs_storage.bytes));
    od3d11_test_zero(ps_storage.bytes, sizeof(ps_storage.bytes));
    device_funcs->pfnCreateVertexShader(device_handle, vs_copy,
                                        vs_handle, (D3D10DDI_HRTSHADER){0}, NULL);
    if (test.last_error != S_OK) goto failed;
    device_funcs->pfnCreatePixelShader(device_handle, ps_copy,
                                       ps_handle, (D3D10DDI_HRTSHADER){0}, NULL);
    if (test.last_error != S_OK) goto failed;

    view_args.hDrvResource = target_handle;
    view_args.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    view_args.ResourceDimension = D3D10DDIRESOURCE_TEXTURE2D;
    view_args.Tex2D.MipSlice = 1u;
    view_args.Tex2D.FirstArraySlice = 0u;
    view_args.Tex2D.ArraySize = 1u;
    view_handle.pDrvPrivate = view_storage.bytes;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnCreateRenderTargetView(device_handle, &view_args,
                                            view_handle,
                                            (D3D10DDI_HRTRENDERTARGETVIEW){0});
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    test.last_error = S_OK;
    view_args.Tex2D.MipSlice = 0u;
    view_args.Tex2D.FirstArraySlice = 1u;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnCreateRenderTargetView(device_handle, &view_args,
                                            view_handle,
                                            (D3D10DDI_HRTRENDERTARGETVIEW){0});
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    test.last_error = S_OK;
    view_args.Tex2D.FirstArraySlice = 0u;
    view_args.Tex2D.ArraySize = 2u;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnCreateRenderTargetView(device_handle, &view_args,
                                            view_handle,
                                            (D3D10DDI_HRTRENDERTARGETVIEW){0});
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    test.last_error = S_OK;
    view_args.Tex2D.ArraySize = 1u;
    device_funcs->pfnCreateRenderTargetView(device_handle, &view_args,
                                            view_handle,
                                            (D3D10DDI_HRTRENDERTARGETVIEW){0});
    if (test.last_error != S_OK) goto failed;

    if (test_mode == OD3D11_DDI_TEST_CHECK_STALE_VIEW) {
        D3D10DDI_HRENDERTARGETVIEW stale_view = {0};
        if (recovery == NULL || recovery->stale_view_valid == 0u) goto failed;
        for (token_index = 0; token_index < sizeof(recovery->stale_view.bytes);
             ++token_index) {
            rejected_target_storage.bytes[token_index] =
                recovery->stale_view.bytes[token_index];
        }
        stale_view.pDrvPrivate = rejected_target_storage.bytes;
        calls_before = test.dispatch_calls;
        errors_before = test.error_calls;
        device_funcs->pfnClearRenderTargetView(device_handle, stale_view,
                                                clear_color);
        if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
            test.dispatch_calls != calls_before || test.last_error != E_INVALIDARG)
            goto failed;
        test.last_error = S_OK;
    }

    device_funcs->pfnClearRenderTargetView(device_handle, view_handle, clear_color);
    if (test.last_error != S_OK) goto failed;
    present.hDevice = (UINT_PTR)device_handle.pDrvPrivate;
    present.hSurfaceToPresent = (UINT_PTR)target_handle.pDrvPrivate;
    errors_before = test.error_calls;
    status = create_device.DXGIBaseDDI.pDXGIDDIBaseFunctions->pfnPresent(&present);
    if (test_mode == OD3D11_DDI_TEST_EXPECT_REMOVAL) {
        if (status != DXGI_ERROR_DEVICE_REMOVED ||
            test.last_error != DXGI_ERROR_DEVICE_REMOVED ||
            test.error_calls != errors_before + 1u ||
            test.failed_transports != 1u || test.dispatch_calls != 7u ||
            test.completed_packets != 6u || test.invalid_transport_sizes != 0u ||
            recovery == NULL) goto failed;
        for (token_index = 0; token_index < sizeof(recovery->stale_view.bytes);
             ++token_index) {
            recovery->stale_view.bytes[token_index] = view_storage.bytes[token_index];
        }
        recovery->stale_view_valid = 1u;
        errors_before = test.error_calls;
        device_funcs->pfnDestroyDevice(device_handle);
        device_destroyed = 1u;
        if (test.error_calls != errors_before + 1u ||
            test.dispatch_calls != 7u ||
            test.last_error != DXGI_ERROR_DEVICE_REMOVED) goto failed;
        test.last_error = S_OK;
        result->status = (uint32_t)DXGI_ERROR_DEVICE_REMOVED;
        result->rejected_status = test.failed_transports;
        return -5;
    }
    if (status != S_OK) goto failed;

    device_funcs->pfnIaSetVertexBuffers(device_handle, 0u, 1u, &vertex_handle,
                                        (const UINT[]){12u}, (const UINT[]){0u});
    device_funcs->pfnVsSetShader(device_handle, vs_handle);
    device_funcs->pfnPsSetShader(device_handle, ps_handle);
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnDraw(device_handle, 3u, 0u);
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_FAIL) goto failed;
    test.last_error = S_OK;

    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnIaSetTopology(
        device_handle, D3D10_DDI_PRIMITIVE_TOPOLOGY_LINELIST);
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    test.last_error = S_OK;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnDraw(device_handle, 3u, 0u);
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_FAIL) goto failed;
    test.last_error = S_OK;

    device_funcs->pfnIaSetTopology(
        device_handle, D3D10_DDI_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    if (test.last_error != S_OK) goto failed;
    calls_before = test.dispatch_calls;
    errors_before = test.error_calls;
    device_funcs->pfnDraw(device_handle, 4u, 0u);
    if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
        test.last_error != E_NOTIMPL) goto failed;
    result->rejected_status = (uint32_t)ODGX_UNSUPPORTED;
    test.last_error = S_OK;
    device_funcs->pfnDraw(device_handle, 3u, 0u);
    if (test.last_error != S_OK) goto failed;
    if (create_device.DXGIBaseDDI.pDXGIDDIBaseFunctions->pfnPresent(&present) != S_OK)
        goto failed;

    if (test_mode == OD3D11_DDI_TEST_RECREATE_IMMUTABLE) {
        const BYTE *replacement_bytes;
        BYTE *source_bytes;
        D3D10DDI_HRESOURCE stale_vertex = {0};
        D3D10DDI_HSHADER stale_pixel_shader = {0};

        replacement_bytes = (const BYTE *)recovery->replacement_vertices;
        source_bytes = mutable_vertices;
        for (token_index = 0; token_index < vertex_bytes; ++token_index)
            source_bytes[token_index] = replacement_bytes[token_index];
        replacement_bytes = (const BYTE *)recovery->replacement_pixel_tokens;
        source_bytes = (BYTE *)ps_copy;
        for (token_index = 0; token_index < pixel_token_bytes; ++token_index)
            source_bytes[token_index] = replacement_bytes[token_index];
        if (ps_copy[1] != recovery->replacement_pixel_token_bytes / sizeof(UINT))
            goto failed;

        device_funcs->pfnClearRenderTargetView(device_handle, view_handle,
                                                clear_color);
        if (test.last_error != S_OK) goto failed;
        device_funcs->pfnDraw(device_handle, 3u, 0u);
        if (test.last_error != S_OK ||
            create_device.DXGIBaseDDI.pDXGIDDIBaseFunctions->pfnPresent(&present) != S_OK)
            goto failed;

        for (token_index = 0; token_index < sizeof(recovery->stale_vertices.bytes);
             ++token_index) {
            recovery->stale_vertices.bytes[token_index] =
                vertex_storage.bytes[token_index];
            recovery->stale_pixel_shader.bytes[token_index] =
                ps_storage.bytes[token_index];
        }
        stale_vertex.pDrvPrivate = recovery->stale_vertices.bytes;
        stale_pixel_shader.pDrvPrivate = recovery->stale_pixel_shader.bytes;
        device_funcs->pfnDestroyResource(device_handle, vertex_handle);
        if (test.last_error != S_OK) goto failed;
        device_funcs->pfnDestroyShader(device_handle, ps_handle);
        if (test.last_error != S_OK) goto failed;

        initial.pSysMem = mutable_vertices;
        replacement_vertex_handle.pDrvPrivate = replacement_vertex_storage.bytes;
        od3d11_test_zero(replacement_vertex_storage.bytes,
                         sizeof(replacement_vertex_storage.bytes));
        device_funcs->pfnCreateResource(device_handle, &resource_args,
                                        replacement_vertex_handle,
                                        (D3D10DDI_HRTRESOURCE){0});
        if (test.last_error != S_OK) goto failed;
        replacement_ps_handle.pDrvPrivate = replacement_ps_storage.bytes;
        od3d11_test_zero(replacement_ps_storage.bytes,
                         sizeof(replacement_ps_storage.bytes));
        device_funcs->pfnCreatePixelShader(
            device_handle, ps_copy, replacement_ps_handle,
            (D3D10DDI_HRTSHADER){0}, NULL);
        if (test.last_error != S_OK) goto failed;

        calls_before = test.dispatch_calls;
        errors_before = test.error_calls;
        device_funcs->pfnIaSetVertexBuffers(
            device_handle, 0u, 1u, &stale_vertex,
            (const UINT[]){12u}, (const UINT[]){0u});
        if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
            test.last_error != E_INVALIDARG) goto failed;
        test.last_error = S_OK;

        device_funcs->pfnIaSetVertexBuffers(
            device_handle, 0u, 1u, &replacement_vertex_handle,
            (const UINT[]){12u}, (const UINT[]){0u});
        device_funcs->pfnVsSetShader(device_handle, vs_handle);
        calls_before = test.dispatch_calls;
        errors_before = test.error_calls;
        device_funcs->pfnPsSetShader(device_handle, stale_pixel_shader);
        if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
            test.last_error != E_INVALIDARG) goto failed;
        test.last_error = S_OK;
        calls_before = test.dispatch_calls;
        errors_before = test.error_calls;
        device_funcs->pfnDraw(device_handle, 3u, 0u);
        if (!od3d11_test_rejected(&test, calls_before, errors_before) ||
            test.last_error != E_FAIL) goto failed;
        test.last_error = S_OK;

        device_funcs->pfnPsSetShader(device_handle, replacement_ps_handle);
        if (test.last_error != S_OK) goto failed;
        device_funcs->pfnClearRenderTargetView(device_handle, view_handle,
                                                clear_color);
        if (test.last_error != S_OK) goto failed;
        device_funcs->pfnDraw(device_handle, 3u, 0u);
        if (test.last_error != S_OK ||
            create_device.DXGIBaseDDI.pDXGIDDIBaseFunctions->pfnPresent(&present) != S_OK)
            goto failed;
    }

    test.last_error = S_OK;
    errors_before = test.error_calls;
    device_funcs->pfnDestroyDevice(device_handle);
    device_destroyed = 1u;
    if (test.error_calls != errors_before || test.last_error != S_OK) goto failed;
    if (test.validation_checks !=
            (test_mode == OD3D11_DDI_TEST_CHECK_STALE_VIEW ? 9u :
             (test_mode == OD3D11_DDI_TEST_RECREATE_IMMUTABLE ? 11u : 8u)) ||
        test.dispatch_calls !=
            (test_mode == OD3D11_DDI_TEST_RECREATE_IMMUTABLE ? 23u : 13u) ||
        test.completed_packets !=
            (test_mode == OD3D11_DDI_TEST_RECREATE_IMMUTABLE ? 23u : 13u) ||
        test.failed_transports != 0u ||
        test.invalid_transport_sizes != 0u)
        goto failed;
    result->status = (uint32_t)S_OK;
    return 0;

failed:
    result->status = (uint32_t)E_FAIL;
    result->rejected_status = (uint32_t)test.last_error;
    if (device_destroyed == 0u && funcs.pfnDestroyDevice != NULL)
        funcs.pfnDestroyDevice(device_handle);
    return -4;
}


int Od3D11DdiTestRun(OD3D11_DISPATCH dispatch, void *context,
                     uint32_t initial_epoch, const void *vertices,
                     uint32_t vertex_bytes, const void *vertex_tokens,
                     uint32_t vertex_token_bytes, const void *pixel_tokens,
                     uint32_t pixel_token_bytes,
                     OD3D11_DDI_TEST_RESULT *result)
{
    return od3d11_ddi_test_run(dispatch, context, initial_epoch, vertices,
                               vertex_bytes, vertex_tokens, vertex_token_bytes,
                               pixel_tokens, pixel_token_bytes,
                               OD3D11_DDI_TEST_NORMAL, NULL, result);
}

int Od3D11DdiTestRunRecovery(OD3D11_DISPATCH dispatch, void *context,
                             uint32_t initial_epoch, const void *vertices,
                             uint32_t vertex_bytes, const void *vertex_tokens,
                             uint32_t vertex_token_bytes, const void *pixel_tokens,
                             uint32_t pixel_token_bytes, uint32_t mode,
                             OD3D11_DDI_TEST_RECOVERY *recovery,
                             OD3D11_DDI_TEST_RESULT *result)
{
    return od3d11_ddi_test_run(dispatch, context, initial_epoch, vertices,
                               vertex_bytes, vertex_tokens, vertex_token_bytes,
                               pixel_tokens, pixel_token_bytes, mode,
                               recovery, result);
}
