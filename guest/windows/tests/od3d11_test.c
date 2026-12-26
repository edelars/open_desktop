#include "../drivers/display/src/od3d11.h"

typedef struct {
    uint32_t epoch;
    uint32_t next_id;
    uint32_t calls;
    uint32_t present_calls;
    uint32_t draw_calls;
    uint32_t destroy_calls;
    uint32_t clear_value;
} TEST_DISPATCH;

static int test_dispatch(void *opaque, ODGX_REQUEST *request,
                         const void *payload)
{
    TEST_DISPATCH *test = (TEST_DISPATCH *)opaque;
    ++test->calls;
    request->status = ODGX_OK;
    request->result_epoch = test->epoch;
    request->result_handle = (ODGX_HANDLE){0u, 0u};
    switch (request->operation) {
    case ODGX_OP_OPEN:
        if (request->epoch != test->epoch) {
            request->status = ODGX_STALE_EPOCH;
            return 0;
        }
        return 1;
    case ODGX_OP_RESET:
        ++test->epoch;
        request->result_epoch = test->epoch;
        return 1;
    case ODGX_OP_TARGET:
    case ODGX_OP_VERTICES:
    case ODGX_OP_VERTEX_SHADER:
    case ODGX_OP_PIXEL_SHADER:
        if ((request->operation == ODGX_OP_VERTICES &&
             (request->data_bytes != 36u || payload == NULL)) ||
            ((request->operation == ODGX_OP_VERTEX_SHADER ||
              request->operation == ODGX_OP_PIXEL_SHADER) &&
             (request->data_bytes != 12u || payload == NULL))) {
            request->status = ODGX_BAD_ARGUMENT;
            return 0;
        }
        request->result_handle.epoch = test->epoch;
        request->result_handle.id = ++test->next_id;
        return 1;
    case ODGX_OP_CLEAR:
        test->clear_value = request->a;
        return 1;
    case ODGX_OP_DRAW:
        if (request->a_handle.id == 0u || request->b_handle.id == 0u ||
            request->c_handle.id == 0u) {
            request->status = ODGX_BAD_OBJECT;
            return 0;
        }
        ++test->draw_calls;
        return 1;
    case ODGX_OP_PRESENT:
        if (payload != NULL) {
            request->status = ODGX_BAD_ARGUMENT;
            return 0;
        }
        ++test->present_calls;
        return 1;
    case ODGX_OP_DESTROY:
        ++test->destroy_calls;
        return 1;
    default:
        request->status = ODGX_UNSUPPORTED;
        return 0;
    }
}

int main(void)
{
    TEST_DISPATCH backend = {5u, 0u, 0u, 0u, 0u, 0u, 0u};
    OD3D11_DEVICE device;
    ODGX_HANDLE target;
    ODGX_HANDLE view;
    ODGX_HANDLE vertices;
    ODGX_HANDLE vs;
    ODGX_HANDLE ps;
    float red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    uint32_t vertex_bytes[9] = {0};
    uint32_t shader_tokens[3] = {0, 3, 0};
    ODGX_STATUS status;

    status = Od3D11Init(&device, test_dispatch, &backend, backend.epoch);
    if (status != ODGX_OK) return 1;
    if (Od3D11CreateTarget(&device, 640u, 480u, &target) != ODGX_OK) return 2;
    if (Od3D11CreateRenderTargetView(&device, target, &view) != ODGX_OK) return 3;
    if (Od3D11ClearRenderTargetView(&device, view, red) != ODGX_OK ||
        backend.clear_value != 0xff0000ffu) return 4;
    if (Od3D11CreateVertices(&device, vertex_bytes, sizeof(vertex_bytes),
                             &vertices) != ODGX_OK) return 5;
    if (Od3D11CreateShader(&device, ODGX_OP_VERTEX_SHADER, shader_tokens,
                           sizeof(shader_tokens), &vs) != ODGX_OK) return 6;
    if (Od3D11CreateShader(&device, ODGX_OP_PIXEL_SHADER, shader_tokens,
                           sizeof(shader_tokens), &ps) != ODGX_OK) return 7;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_BAD_STATE) return 8;
    if (Od3D11BindVertexBuffer(&device, vertices, 12u, 0u) != ODGX_OK) return 9;
    if (Od3D11BindShaders(&device, vs, ps) != ODGX_OK) return 10;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_OK || backend.draw_calls != 1u) return 11;
    if (Od3D11Present(&device, target) != ODGX_OK ||
        backend.present_calls != 1u) return 12;
    if (Od3D11Reset(&device) != ODGX_OK || device.epoch != 6u) return 13;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_BAD_STATE) return 14;
    if (Od3D11CreateTarget(&device, 1u, 1u, &target) != ODGX_OK) return 15;
    if (Od3D11Destroy(&device) != ODGX_OK || backend.destroy_calls != 1u) return 16;
    if (Od3D11Init(&device, test_dispatch, &backend, backend.epoch) != ODGX_OK) return 17;
    if (Od3D11Destroy(&device) != ODGX_OK) return 18;
    return 0;
}
