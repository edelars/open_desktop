#include "../drivers/display/src/od3d11.h"
#include "../drivers/display/src/odgx_packet.h"

typedef struct {
    uint32_t epoch;
    uint32_t next_call_id;
    uint32_t next_fence;
    uint32_t calls;
    uint32_t present_calls;
    uint32_t draw_calls;
    uint32_t destroy_calls;
    uint32_t clear_value;
    uint32_t width;
    uint32_t height;
    uint32_t repeat_fence_once;
    uint32_t wrong_reply_id_once;
} TEST_DISPATCH;

static uint32_t test_dispatch(void *opaque, const uint8_t *input,
                              uint32_t input_bytes, uint8_t *output,
                              uint32_t output_capacity)
{
    TEST_DISPATCH *test = (TEST_DISPATCH *)opaque;
    uint32_t call_id;
    uint32_t operation;
    uint32_t epoch;
    uint32_t data_bytes;
    uint32_t status = ODGX_OK;
    uint32_t result_epoch = 0u;
    uint32_t fence = 0u;
    uint32_t result_handle_epoch = 0u;
    uint32_t result_handle_id = 0u;
    uint32_t width = 0u;
    uint32_t height = 0u;
    uint32_t stride = 0u;
    uint32_t bytes = 0u;
    uint32_t i;
    const uint8_t *payload;

    if (input == NULL || output == NULL ||
        input_bytes < ODGX_PACKET_HEADER_BYTES ||
        input_bytes > ODGX_PACKET_MAX_BYTES ||
        output_capacity < ODGX_PACKET_REPLY_BYTES ||
        OdGxPacketGetU32(input, ODGX_PACKET_REQ_MAGIC) !=
            ODGX_PACKET_MAGIC_REQUEST ||
        OdGxPacketGetU32(input, ODGX_PACKET_REQ_VERSION) !=
            ODGX_PACKET_VERSION ||
        OdGxPacketGetU32(input, ODGX_PACKET_REQ_TOTAL_BYTES) != input_bytes) {
        return 0u;
    }
    data_bytes = OdGxPacketGetU32(input, ODGX_PACKET_REQ_DATA_BYTES);
    if (data_bytes > ODGX_PACKET_MAX_PAYLOAD_BYTES ||
        data_bytes != input_bytes - ODGX_PACKET_HEADER_BYTES ||
        test->next_call_id == 0u ||
        OdGxPacketGetU32(input, ODGX_PACKET_REQ_CALL_ID) != test->next_call_id) {
        return 0u;
    }
    call_id = test->next_call_id;
    test->next_call_id = call_id == UINT32_MAX ? 0u : call_id + 1u;
    operation = OdGxPacketGetU32(input, ODGX_PACKET_REQ_OPERATION);
    epoch = OdGxPacketGetU32(input, ODGX_PACKET_REQ_EPOCH);
    payload = data_bytes == 0u ? NULL : input + ODGX_PACKET_HEADER_BYTES;
    ++test->calls;

    switch (operation) {
    case ODGX_OP_OPEN:
        if (epoch != test->epoch) status = ODGX_STALE_EPOCH;
        else result_epoch = test->epoch;
        break;
    case ODGX_OP_RESET:
        if (epoch != test->epoch || test->epoch == UINT32_MAX) {
            status = ODGX_STALE_EPOCH;
        } else {
            ++test->epoch;
            test->next_fence = 0u;
            result_epoch = test->epoch;
        }
        break;
    case ODGX_OP_TARGET:
        test->width = OdGxPacketGetU32(input, ODGX_PACKET_REQ_A);
        test->height = OdGxPacketGetU32(input, ODGX_PACKET_REQ_B);
        result_epoch = test->epoch;
        fence = ++test->next_fence;
        result_handle_epoch = test->epoch;
        result_handle_id = fence;
        break;
    case ODGX_OP_VERTICES:
    case ODGX_OP_VERTEX_SHADER:
    case ODGX_OP_PIXEL_SHADER:
        if (payload == NULL ||
            (operation == ODGX_OP_VERTICES && data_bytes != 36u) ||
            (operation != ODGX_OP_VERTICES &&
             (data_bytes < 12u || (data_bytes & 3u) != 0u))) {
            status = ODGX_BAD_ARGUMENT;
        } else {
            result_epoch = test->epoch;
            if (test->repeat_fence_once != 0u) {
                test->repeat_fence_once = 0u;
                fence = test->next_fence;
            } else {
                fence = ++test->next_fence;
            }
            result_handle_epoch = test->epoch;
            result_handle_id = fence;
        }
        break;
    case ODGX_OP_CLEAR:
        test->clear_value = OdGxPacketGetU32(input, ODGX_PACKET_REQ_A);
        result_epoch = test->epoch;
        fence = ++test->next_fence;
        break;
    case ODGX_OP_DRAW:
        if (OdGxPacketGetU32(input, ODGX_PACKET_REQ_A_HANDLE_ID) == 0u ||
            OdGxPacketGetU32(input, ODGX_PACKET_REQ_B_HANDLE_ID) == 0u ||
            OdGxPacketGetU32(input, ODGX_PACKET_REQ_C_HANDLE_ID) == 0u) {
            status = ODGX_BAD_OBJECT;
        } else {
            ++test->draw_calls;
            result_epoch = test->epoch;
            fence = ++test->next_fence;
        }
        break;
    case ODGX_OP_PRESENT:
        if (payload != NULL) {
            status = ODGX_BAD_ARGUMENT;
        } else {
            ++test->present_calls;
            result_epoch = test->epoch;
            fence = ++test->next_fence;
            width = test->width;
            height = test->height;
            stride = width * 4u;
            bytes = height * stride;
        }
        break;
    case ODGX_OP_DESTROY:
        ++test->destroy_calls;
        result_epoch = test->epoch;
        fence = ++test->next_fence;
        break;
    default:
        status = ODGX_UNSUPPORTED;
        break;
    }

    for (i = 0u; i < ODGX_PACKET_REPLY_BYTES; ++i) output[i] = 0u;
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_MAGIC, ODGX_PACKET_MAGIC_REPLY);
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_VERSION, ODGX_PACKET_VERSION);
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_TOTAL_BYTES,
                     ODGX_PACKET_REPLY_BYTES);
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_CALL_ID,
                     test->wrong_reply_id_once != 0u ? call_id + 1u : call_id);
    test->wrong_reply_id_once = 0u;
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_OPERATION, operation);
    OdGxPacketPutU32(output, ODGX_PACKET_REPLY_STATUS, status);
    if (status == ODGX_OK) {
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_RESULT_EPOCH, result_epoch);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_FENCE, fence);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_HANDLE_EPOCH,
                         result_handle_epoch);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_HANDLE_ID, result_handle_id);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_WIDTH, width);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_HEIGHT, height);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_STRIDE, stride);
        OdGxPacketPutU32(output, ODGX_PACKET_REPLY_DATA_BYTES, bytes);
    }
    return ODGX_PACKET_REPLY_BYTES;
}

int main(void)
{
    TEST_DISPATCH backend = {0};
    OD3D11_DEVICE device;
    ODGX_HANDLE target;
    ODGX_HANDLE view;
    ODGX_HANDLE vertices;
    ODGX_HANDLE vs;
    ODGX_HANDLE ps;
    float red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    uint32_t vertex_bytes[9] = {0};
    uint32_t shader_tokens[3] = {0, 3, 0};
    uint32_t calls_before;
    ODGX_STATUS status;

    backend.epoch = 5u;
    backend.next_call_id = 1u;
    status = Od3D11Init(&device, test_dispatch, &backend, backend.epoch);
    if (status != ODGX_OK || device.next_call_id != 2u) return 1;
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
    calls_before = backend.calls;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_BAD_STATE ||
        backend.calls != calls_before) return 8;
    if (Od3D11BindVertexBuffer(&device, vertices, 12u, 0u) != ODGX_OK) return 9;
    if (Od3D11BindShaders(&device, vs, ps) != ODGX_OK) return 10;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_OK || backend.draw_calls != 1u)
        return 11;
    if (Od3D11Present(&device, target) != ODGX_OK ||
        backend.present_calls != 1u) return 12;
    if (Od3D11Reset(&device) != ODGX_OK || device.epoch != 6u ||
        device.next_call_id != 11u || backend.next_call_id != 11u) return 13;
    if (Od3D11Draw(&device, 3u, 0u) != ODGX_BAD_STATE) return 14;
    if (Od3D11CreateTarget(&device, 1u, 1u, &target) != ODGX_OK) return 15;
    if (Od3D11Destroy(&device) != ODGX_OK || backend.destroy_calls != 1u) return 16;
    backend.next_call_id = 1u; /* New KMD context after the prior destroy. */
    backend.next_fence = 0u;
    if (Od3D11Init(&device, test_dispatch, &backend, backend.epoch) != ODGX_OK)
        return 17;
    if (Od3D11CreateTarget(&device, 2u, 2u, &target) != ODGX_OK) return 18;
    backend.repeat_fence_once = 1u;
    vertices = (ODGX_HANDLE){0xaaaaaaaau, 0xbbbbbbbbu};
    calls_before = backend.calls;
    if (Od3D11CreateVertices(&device, vertex_bytes, sizeof(vertex_bytes),
                             &vertices) != ODGX_MALFORMED ||
        vertices.epoch != 0xaaaaaaaau || vertices.id != 0xbbbbbbbbu ||
        device.vertices.epoch != 0u || device.vertices.id != 0u ||
        device.target.epoch != target.epoch || device.target.id != target.id ||
        device.last_fence != target.id)
        return 19;
    if (Od3D11Present(&device, target) != ODGX_DEVICE_LOST ||
        backend.calls != calls_before + 1u) return 20;
    if (Od3D11Destroy(&device) != ODGX_DEVICE_LOST) return 21;

    backend.next_call_id = 1u; /* A distinct KMD context for correlation test. */
    backend.next_fence = 0u;
    if (Od3D11Init(&device, test_dispatch, &backend, backend.epoch) != ODGX_OK)
        return 22;
    backend.wrong_reply_id_once = 1u;
    calls_before = backend.calls;
    if (Od3D11CreateTarget(&device, 2u, 2u, &target) != ODGX_MALFORMED)
        return 23;
    if (Od3D11CreateTarget(&device, 2u, 2u, &target) != ODGX_DEVICE_LOST ||
        backend.calls != calls_before + 1u) return 24;
    return 0;
}
