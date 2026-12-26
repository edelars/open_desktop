#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "od3d11.h"
#ifdef OD_D3D11_TEST_DDI
#include "../../guest/windows/tests/od3d11_ddi_test.h"
#endif

/* Host callbacks are implemented by the ignored Rust integration test. */
typedef struct {
    void *context;
    uint32_t (*read32)(void *context, uint32_t offset);
    void (*write32)(void *context, uint32_t offset, uint32_t value);
    void (*barrier)(void *context);
    int (*stage_copy)(void *context, uint64_t gpa, const void *source,
                      uint32_t bytes);
    uint64_t (*ticks)(void *context);
    void (*wait)(void *context);
    void (*image_ready)(void *context, const uint32_t *scratch,
                        uint32_t width, uint32_t height, uint32_t stride);
} ODGX_BUS_HOST;

typedef struct {
    uint32_t status;
    uint32_t image_count;
    uint32_t rejected_status;
} ODGX_BUS_RESULT;

typedef struct {
    const ODGX_BUS_HOST *host;
    ODGX_CONTEXT *kmd;
    uint64_t owner;
    uint32_t *scratch;
    ODGX_BUS_RESULT *result;
} ODGX_BUS_CONTEXT;

static uint32_t bus_read32(void *opaque, uint32_t offset)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    return context->host->read32(context->host->context, offset);
}

static void bus_write32(void *opaque, uint32_t offset, uint32_t value)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    context->host->write32(context->host->context, offset, value);
}

static void bus_barrier(void *opaque)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    context->host->barrier(context->host->context);
}

static int bus_stage_copy(void *opaque, uint64_t gpa, const void *source,
                          uint32_t bytes)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    return context->host->stage_copy(context->host->context, gpa, source,
                                     bytes);
}

static uint64_t bus_ticks(void *opaque)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    return context->host->ticks(context->host->context);
}

static void bus_wait(void *opaque)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    context->host->wait(context->host->context);
}

static void bus_image_ready(void *opaque, const uint32_t *scratch,
                            uint32_t width, uint32_t height, uint32_t stride)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    context->host->image_ready(context->host->context, scratch, width, height,
                               stride);
    context->result->image_count += 1u;
}

static int kmd_dispatch(void *opaque, ODGX_REQUEST *request,
                        const void *payload)
{
    ODGX_BUS_CONTEXT *context = (ODGX_BUS_CONTEXT *)opaque;
    uint8_t kmd_payload[ODGX_MAX_SHADER_BYTES];
    uint32_t *scratch = request->operation == ODGX_OP_PRESENT
                            ? context->scratch
                            : NULL;
    uint32_t scratch_words = scratch != NULL ? ODGX_MAX_IMAGE_WORDS : 0u;
    if (request->data_bytes > sizeof(kmd_payload) ||
        (request->data_bytes != 0u && payload == NULL)) {
        request->status = ODGX_LIMIT;
        return 0;
    }
    if (request->data_bytes != 0u) {
        memcpy(kmd_payload, payload, request->data_bytes);
        payload = kmd_payload;
    }
    (void)OdGxExecute(context->kmd, context->owner, request, payload, scratch,
                      scratch_words);
    return request->status == ODGX_OK;
}

/*
 * Run a portable UMD command sequence through the real ODGX KMD. Rust supplies
 * callbacks backed by DisplayGraphicsLab's MachineBus and Metal completion.
 * Compile this file together with odgx.c and od3d11.c as a macOS dylib.
 */
int odgx_bus_run(const ODGX_BUS_HOST *host, const void *vertices,
                 uint32_t vertex_bytes, const void *vertex_tokens,
                 uint32_t vertex_token_bytes, const void *pixel_tokens,
                 uint32_t pixel_token_bytes, ODGX_BUS_RESULT *result)
{
    const uint64_t owner = UINT64_C(0x4f44475842555331);
    ODGX_IO io;
    ODGX_CONTEXT kmd;
    ODGX_BUS_CONTEXT bridge;
#ifndef OD_D3D11_TEST_DDI
    OD3D11_DEVICE device;
    ODGX_HANDLE target = {0u, 0u};
    ODGX_HANDLE vertex_handle = {0u, 0u};
    ODGX_HANDLE vertex_shader = {0u, 0u};
    ODGX_HANDLE pixel_shader = {0u, 0u};
    ODGX_HANDLE view = {0u, 0u};
    float background[4] = {25.0f / 255.0f, 25.0f / 255.0f,
                           112.0f / 255.0f, 1.0f};
    uint32_t device_ready = 0u;
#endif
    uint32_t *scratch;
    ODGX_STATUS status = ODGX_BAD_ARGUMENT;
    uint32_t kmd_ready = 0u;

    if (result == NULL) {
        return -1;
    }
    memset(result, 0, sizeof(*result));
    result->status = ODGX_BAD_ARGUMENT;
    if (host == NULL || host->read32 == NULL || host->write32 == NULL ||
        host->barrier == NULL || host->stage_copy == NULL ||
        host->ticks == NULL || host->wait == NULL ||
        host->image_ready == NULL || vertices == NULL || vertex_tokens == NULL ||
        pixel_tokens == NULL || vertex_bytes == 0u || vertex_token_bytes == 0u ||
        pixel_token_bytes == 0u) {
        return -1;
    }

    scratch = (uint32_t *)calloc(ODGX_MAX_IMAGE_WORDS, sizeof(uint32_t));
    if (scratch == NULL) {
        result->status = ODGX_NO_MEMORY;
        return -1;
    }
    memset(&kmd, 0, sizeof(kmd));
#ifndef OD_D3D11_TEST_DDI
    memset(&device, 0, sizeof(device));
#endif
    memset(&io, 0, sizeof(io));
    bridge.host = host;
    bridge.kmd = &kmd;
    bridge.owner = owner;
    bridge.scratch = scratch;
    bridge.result = result;

    io.context = &bridge;
    io.read32 = bus_read32;
    io.write32 = bus_write32;
    io.barrier = bus_barrier;
    io.stage_copy = bus_stage_copy;
    io.staging_gpa = UINT64_C(0x20000);
    io.staging_bytes = ODGX_MAX_SHADER_BYTES;
    io.ticks = bus_ticks;
    io.wait = bus_wait;
    io.timeout_ticks = UINT64_C(100000);
    io.image_ready = bus_image_ready;

    if (!OdGxInit(&kmd, &io, owner)) {
        status = ODGX_INVALID_CONTEXT;
        goto done;
    }
    kmd_ready = 1u;
#ifdef OD_D3D11_TEST_DDI
    {
        OD3D11_DDI_TEST_RESULT ddi_result = {0u, 0u};
        int ddi_status = Od3D11DdiTestRun(
            kmd_dispatch, &bridge, io.read32(io.context, 0x0cu),
            vertices, vertex_bytes, vertex_tokens, vertex_token_bytes,
            pixel_tokens, pixel_token_bytes, &ddi_result);
        result->rejected_status = ddi_result.rejected_status;
        if (ddi_status != 0 || ddi_result.status != 0u) {
            status = ODGX_BAD_STATE;
            goto done;
        }
        status = ODGX_OK;
    }
    goto done;
#else
    status = Od3D11Init(&device, kmd_dispatch, &bridge,
                        io.read32(io.context, 0x0cu));
    if (status != ODGX_OK) {
        goto done;
    }
    device_ready = 1u;

    status = Od3D11CreateTarget(&device, 800u, 600u, &target);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11CreateVertices(&device, vertices, vertex_bytes,
                                  &vertex_handle);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11CreateShader(&device, ODGX_OP_VERTEX_SHADER, vertex_tokens,
                                vertex_token_bytes, &vertex_shader);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11CreateShader(&device, ODGX_OP_PIXEL_SHADER, pixel_tokens,
                                pixel_token_bytes, &pixel_shader);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11CreateRenderTargetView(&device, target, &view);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11ClearRenderTargetView(&device, view, background);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11Present(&device, target);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11BindVertexBuffer(&device, vertex_handle, 12u, 0u);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11BindShaders(&device, vertex_shader, pixel_shader);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11Draw(&device, 3u, 0u);
    if (status != ODGX_OK) {
        goto done;
    }
    status = Od3D11Present(&device, target);
    if (status != ODGX_OK) {
        goto done;
    }

    result->rejected_status = (uint32_t)Od3D11Draw(&device, 4u, 0u);
    if (result->rejected_status != ODGX_UNSUPPORTED) {
        status = ODGX_BAD_STATE;
        goto done;
    }
    status = ODGX_OK;
#endif

done:
#ifndef OD_D3D11_TEST_DDI
    if (device_ready != 0u) {
        ODGX_STATUS destroy_status = Od3D11Destroy(&device);
        if (status == ODGX_OK && destroy_status != ODGX_OK) {
            status = destroy_status;
        }
    }
#endif
    if (kmd_ready != 0u && !OdGxStop(&kmd, owner) && status == ODGX_OK) {
        status = ODGX_BAD_STATE;
    }
    result->status = (uint32_t)status;
    free(scratch);
    return status == ODGX_OK ? 0 : -1;
}
