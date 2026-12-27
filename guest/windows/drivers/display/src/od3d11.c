#include "od3d11.h"
#include "odgx_packet.h"

#define OD3D11_VERTEX_BYTES 36u
#define OD3D11_VERTEX_STRIDE 12u

static int od3d11_handle_equal(ODGX_HANDLE a, ODGX_HANDLE b)
{
    return a.epoch == b.epoch && a.id == b.id && a.id != 0u;
}

static int od3d11_handle_zero(ODGX_HANDLE handle)
{
    return handle.epoch == 0u && handle.id == 0u;
}

static int od3d11_reply_zero_tail(const uint8_t *reply)
{
    uint32_t offset;
    for (offset = ODGX_PACKET_REPLY_RESULT_EPOCH;
         offset < ODGX_PACKET_REPLY_BYTES; offset += 4u) {
        if (OdGxPacketGetU32(reply, offset) != 0u) {
            return 0;
        }
    }
    return 1;
}

static int od3d11_reply_consistent(const OD3D11_DEVICE *device,
                                   const ODGX_REQUEST *request,
                                   const uint8_t *reply)
{
    uint32_t result_epoch =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_RESULT_EPOCH);
    uint32_t fence = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_FENCE);
    uint32_t handle_epoch =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HANDLE_EPOCH);
    uint32_t handle_id = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HANDLE_ID);
    uint32_t width = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_WIDTH);
    uint32_t height = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HEIGHT);
    uint32_t stride = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_STRIDE);
    uint32_t bytes = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_DATA_BYTES);
    uint32_t op = request->operation;
    if (OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_MAGIC) !=
            ODGX_PACKET_MAGIC_REPLY ||
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_VERSION) !=
            ODGX_PACKET_VERSION ||
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_TOTAL_BYTES) !=
            ODGX_PACKET_REPLY_BYTES ||
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_CALL_ID) !=
            device->next_call_id ||
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_OPERATION) != op) {
        return 0;
    }
    if (request->status != ODGX_OK) {
        return request->status <= ODGX_INVALID_CONTEXT &&
               od3d11_reply_zero_tail(reply);
    }
    switch (op) {
    case ODGX_OP_OPEN:
        return result_epoch == request->epoch && fence == 0u &&
               handle_epoch == 0u && handle_id == 0u && width == 0u &&
               height == 0u && stride == 0u && bytes == 0u;
    case ODGX_OP_RESET:
        return request->epoch != UINT32_MAX &&
               result_epoch == request->epoch + 1u && fence == 0u &&
               handle_epoch == 0u && handle_id == 0u && width == 0u &&
               height == 0u && stride == 0u && bytes == 0u;
    case ODGX_OP_TARGET:
    case ODGX_OP_VERTICES:
    case ODGX_OP_VERTEX_SHADER:
    case ODGX_OP_PIXEL_SHADER:
        return result_epoch == device->epoch && fence > device->last_fence &&
               handle_epoch == result_epoch && handle_id == fence &&
               width == 0u && height == 0u && stride == 0u && bytes == 0u;
    case ODGX_OP_PRESENT:
        return result_epoch == device->epoch && fence > device->last_fence &&
               handle_epoch == 0u && handle_id == 0u &&
               width == device->width && height == device->height &&
               stride == device->width * 4u &&
               bytes == device->height * stride;
    case ODGX_OP_CLEAR:
    case ODGX_OP_DRAW:
    case ODGX_OP_DESTROY:
        return result_epoch == device->epoch && fence > device->last_fence &&
               handle_epoch == 0u && handle_id == 0u && width == 0u &&
               height == 0u && stride == 0u && bytes == 0u;
    default:
        return 0;
    }
}

static ODGX_STATUS od3d11_call(OD3D11_DEVICE *device,
                               ODGX_REQUEST *request,
                               const void *payload)
{
    uint8_t reply[ODGX_PACKET_REPLY_BYTES];
    uint32_t call_id;
    uint32_t input_bytes;
    uint32_t transport_bytes;
    uint32_t i;
    uint8_t *packet;
    if (device == NULL || device->initialized == 0u ||
        device->dispatch == NULL || request == NULL) {
        return ODGX_INVALID_CONTEXT;
    }
    if (device->in_call != 0u) {
        return ODGX_BUSY;
    }
    if (device->transport_failed != 0u) {
        return ODGX_DEVICE_LOST;
    }
    if (device->next_call_id == 0u) {
        return ODGX_LIMIT;
    }
    if (request->data_bytes > ODGX_PACKET_MAX_PAYLOAD_BYTES) {
        return ODGX_LIMIT;
    }
    if ((request->data_bytes != 0u && payload == NULL) ||
        (request->data_bytes == 0u && payload != NULL)) {
        return ODGX_BAD_ARGUMENT;
    }
    device->in_call = 1u;
    call_id = device->next_call_id;
    input_bytes = ODGX_PACKET_HEADER_BYTES + request->data_bytes;
    packet = device->packet_buffer;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_MAGIC,
                     ODGX_PACKET_MAGIC_REQUEST);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_VERSION, ODGX_PACKET_VERSION);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_TOTAL_BYTES, input_bytes);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_CALL_ID, call_id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OPERATION, request->operation);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_EPOCH, request->epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_EPOCH, request->object.epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_ID, request->object.id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A_HANDLE_EPOCH,
                     request->a_handle.epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A_HANDLE_ID, request->a_handle.id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B_HANDLE_EPOCH,
                     request->b_handle.epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B_HANDLE_ID, request->b_handle.id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_C_HANDLE_EPOCH,
                     request->c_handle.epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_C_HANDLE_ID, request->c_handle.id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A, request->a);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B, request->b);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_C, request->c);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_DATA_BYTES, request->data_bytes);
    for (i = 0u; i < request->data_bytes; ++i) {
        packet[ODGX_PACKET_HEADER_BYTES + i] = ((const uint8_t *)payload)[i];
    }
    transport_bytes = device->dispatch(device->context, packet, input_bytes,
                                       reply, ODGX_PACKET_REPLY_BYTES);
    if (transport_bytes != ODGX_PACKET_REPLY_BYTES) {
        device->transport_failed = 1u;
        device->in_call = 0u;
        return ODGX_DEVICE_LOST;
    }
    request->status = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_STATUS);
    if (!od3d11_reply_consistent(device, request, reply)) {
        device->transport_failed = 1u;
        device->in_call = 0u;
        return ODGX_MALFORMED;
    }
    device->next_call_id = call_id == UINT32_MAX ? 0u : call_id + 1u;
    if (request->status == ODGX_OK) {
        if (request->operation == ODGX_OP_RESET) {
            device->last_fence = 0u;
        } else {
            device->last_fence =
                OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_FENCE);
        }
    }
    request->result_epoch =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_RESULT_EPOCH);
    request->fence = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_FENCE);
    request->result_handle.epoch =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HANDLE_EPOCH);
    request->result_handle.id =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HANDLE_ID);
    request->result_width = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_WIDTH);
    request->result_height = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_HEIGHT);
    request->result_stride = OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_STRIDE);
    request->result_bytes =
        OdGxPacketGetU32(reply, ODGX_PACKET_REPLY_DATA_BYTES);
    device->in_call = 0u;
    return (ODGX_STATUS)request->status;
}

static void od3d11_request(OD3D11_DEVICE *device, ODGX_REQUEST *request,
                           uint32_t operation)
{
    request->operation = operation;
    request->status = ODGX_OK;
    request->epoch = device->epoch;
    request->object = (ODGX_HANDLE){0u, 0u};
    request->a_handle = (ODGX_HANDLE){0u, 0u};
    request->b_handle = (ODGX_HANDLE){0u, 0u};
    request->c_handle = (ODGX_HANDLE){0u, 0u};
}

ODGX_STATUS Od3D11Init(OD3D11_DEVICE *device, OD3D11_DISPATCH dispatch,
                       void *context, uint32_t initial_epoch)
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    if (device == NULL || dispatch == NULL || initial_epoch == 0u) {
        return ODGX_BAD_ARGUMENT;
    }
    device->context = context;
    device->dispatch = dispatch;
    device->initialized = 1u;
    device->epoch = initial_epoch;
    device->target = (ODGX_HANDLE){0u, 0u};
    device->vertices = (ODGX_HANDLE){0u, 0u};
    device->vertex_shader = (ODGX_HANDLE){0u, 0u};
    device->pixel_shader = (ODGX_HANDLE){0u, 0u};
    device->bound_vertices = (ODGX_HANDLE){0u, 0u};
    device->bound_vertex_shader = (ODGX_HANDLE){0u, 0u};
    device->bound_pixel_shader = (ODGX_HANDLE){0u, 0u};
    device->width = 0u;
    device->height = 0u;
    device->in_call = 0u;
    device->next_call_id = 1u;
    device->last_fence = 0u;
    device->transport_failed = 0u;
    od3d11_request(device, &request, ODGX_OP_OPEN);
    status = od3d11_call(device, &request, NULL);
    if (status != ODGX_OK || request.result_epoch != device->epoch) {
        device->initialized = 0u;
        device->dispatch = NULL;
        device->context = NULL;
        return status == ODGX_OK ? ODGX_STALE_EPOCH : status;
    }
    return ODGX_OK;
}

static ODGX_STATUS od3d11_destroy_handle(OD3D11_DEVICE *device,
                                         ODGX_HANDLE handle)
{
    ODGX_REQUEST request = {0};
    if (od3d11_handle_zero(handle)) {
        return ODGX_OK;
    }
    od3d11_request(device, &request, ODGX_OP_DESTROY);
    request.object = handle;
    return od3d11_call(device, &request, NULL);
}

ODGX_STATUS Od3D11DestroyResource(OD3D11_DEVICE *device,
                                  ODGX_HANDLE resource)
{
    ODGX_STATUS status;
    if (device == NULL || device->initialized == 0u || resource.id == 0u ||
        resource.epoch != device->epoch) {
        return ODGX_BAD_OBJECT;
    }
    status = od3d11_destroy_handle(device, resource);
    if (status != ODGX_OK) {
        return status;
    }
    if (od3d11_handle_equal(device->target, resource)) {
        device->target = (ODGX_HANDLE){0u, 0u};
        device->width = 0u;
        device->height = 0u;
    }
    if (od3d11_handle_equal(device->vertices, resource)) {
        device->vertices = (ODGX_HANDLE){0u, 0u};
        device->bound_vertices = (ODGX_HANDLE){0u, 0u};
    }
    if (od3d11_handle_equal(device->vertex_shader, resource)) {
        device->vertex_shader = (ODGX_HANDLE){0u, 0u};
        device->bound_vertex_shader = (ODGX_HANDLE){0u, 0u};
    }
    if (od3d11_handle_equal(device->pixel_shader, resource)) {
        device->pixel_shader = (ODGX_HANDLE){0u, 0u};
        device->bound_pixel_shader = (ODGX_HANDLE){0u, 0u};
    }
    return ODGX_OK;
}

ODGX_STATUS Od3D11Destroy(OD3D11_DEVICE *device)
{
    ODGX_STATUS first = ODGX_OK;
    ODGX_STATUS status;
    if (device == NULL || device->initialized == 0u) {
        return ODGX_INVALID_CONTEXT;
    }
#define OD3D11_TRY_DESTROY(field) do { \
    status = od3d11_destroy_handle(device, device->field); \
    if (first == ODGX_OK && status != ODGX_OK) first = status; \
    device->field = (ODGX_HANDLE){0u, 0u}; \
} while (0)
    OD3D11_TRY_DESTROY(target);
    OD3D11_TRY_DESTROY(vertices);
    OD3D11_TRY_DESTROY(vertex_shader);
    OD3D11_TRY_DESTROY(pixel_shader);
#undef OD3D11_TRY_DESTROY
    device->initialized = 0u;
    device->dispatch = NULL;
    device->context = NULL;
    device->epoch = 0u;
    device->width = 0u;
    device->height = 0u;
    return first;
}

ODGX_STATUS Od3D11Reset(OD3D11_DEVICE *device)
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    uint32_t next_epoch;
    if (device == NULL || device->initialized == 0u || device->epoch == 0u) {
        return ODGX_INVALID_CONTEXT;
    }
    od3d11_request(device, &request, ODGX_OP_RESET);
    status = od3d11_call(device, &request, NULL);
    if (status != ODGX_OK) {
        return status;
    }
    next_epoch = request.result_epoch;
    if (next_epoch == 0u || next_epoch == device->epoch) {
        return ODGX_STALE_EPOCH;
    }
    device->epoch = next_epoch;
    device->target = (ODGX_HANDLE){0u, 0u};
    device->vertices = (ODGX_HANDLE){0u, 0u};
    device->vertex_shader = (ODGX_HANDLE){0u, 0u};
    device->pixel_shader = (ODGX_HANDLE){0u, 0u};
    device->bound_vertices = (ODGX_HANDLE){0u, 0u};
    device->bound_vertex_shader = (ODGX_HANDLE){0u, 0u};
    device->bound_pixel_shader = (ODGX_HANDLE){0u, 0u};
    device->width = 0u;
    device->height = 0u;
    od3d11_request(device, &request, ODGX_OP_OPEN);
    status = od3d11_call(device, &request, NULL);
    if (status != ODGX_OK || request.result_epoch != next_epoch) {
        device->initialized = 0u;
        return status == ODGX_OK ? ODGX_STALE_EPOCH : status;
    }
    return ODGX_OK;
}

ODGX_STATUS Od3D11CreateTarget(OD3D11_DEVICE *device, uint32_t width,
                               uint32_t height, ODGX_HANDLE *target)
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    if (device == NULL || device->initialized == 0u || target == NULL) {
        return ODGX_BAD_ARGUMENT;
    }
    if (device->target.id != 0u || width == 0u || height == 0u ||
        width > ODGX_MAX_WIDTH || height > ODGX_MAX_HEIGHT) {
        return ODGX_BAD_ARGUMENT;
    }
    od3d11_request(device, &request, ODGX_OP_TARGET);
    request.a = width;
    request.b = height;
    status = od3d11_call(device, &request, NULL);
    if (status != ODGX_OK) {
        return status;
    }
    if (request.result_handle.id == 0u ||
        request.result_handle.epoch != device->epoch) {
        return ODGX_MALFORMED;
    }
    device->target = request.result_handle;
    device->width = width;
    device->height = height;
    *target = device->target;
    return ODGX_OK;
}

ODGX_STATUS Od3D11CreateVertices(OD3D11_DEVICE *device, const void *bytes,
                                 uint32_t byte_count, ODGX_HANDLE *vertices)
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    if (device == NULL || device->initialized == 0u || bytes == NULL ||
        vertices == NULL || byte_count != OD3D11_VERTEX_BYTES ||
        device->vertices.id != 0u) {
        return ODGX_BAD_ARGUMENT;
    }
    od3d11_request(device, &request, ODGX_OP_VERTICES);
    request.data_bytes = byte_count;
    status = od3d11_call(device, &request, bytes);
    if (status != ODGX_OK) {
        return status;
    }
    if (request.result_handle.id == 0u ||
        request.result_handle.epoch != device->epoch) {
        return ODGX_MALFORMED;
    }
    device->vertices = request.result_handle;
    *vertices = device->vertices;
    return ODGX_OK;
}

ODGX_STATUS Od3D11CreateShader(OD3D11_DEVICE *device, uint32_t operation,
                               const void *tokens, uint32_t byte_count,
                               ODGX_HANDLE *shader)
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    if (device == NULL || device->initialized == 0u || tokens == NULL ||
        shader == NULL || (operation != ODGX_OP_VERTEX_SHADER &&
                           operation != ODGX_OP_PIXEL_SHADER)) {
        return ODGX_BAD_ARGUMENT;
    }
    if ((operation == ODGX_OP_VERTEX_SHADER && device->vertex_shader.id != 0u) ||
        (operation == ODGX_OP_PIXEL_SHADER && device->pixel_shader.id != 0u)) {
        return ODGX_BAD_STATE;
    }
    if (byte_count > ODGX_MAX_SHADER_BYTES) {
        return ODGX_LIMIT;
    }
    if (byte_count < 12u || (byte_count & 3u) != 0u) {
        return ODGX_BAD_ARGUMENT;
    }
    od3d11_request(device, &request, operation);
    request.data_bytes = byte_count;
    status = od3d11_call(device, &request, tokens);
    if (status != ODGX_OK) {
        return status;
    }
    if (request.result_handle.id == 0u ||
        request.result_handle.epoch != device->epoch) {
        return ODGX_MALFORMED;
    }
    if (operation == ODGX_OP_VERTEX_SHADER) {
        device->vertex_shader = request.result_handle;
    } else {
        device->pixel_shader = request.result_handle;
    }
    *shader = request.result_handle;
    return ODGX_OK;
}

ODGX_STATUS Od3D11CreateRenderTargetView(OD3D11_DEVICE *device,
                                         ODGX_HANDLE target,
                                         ODGX_HANDLE *view)
{
    if (device == NULL || device->initialized == 0u || view == NULL ||
        !od3d11_handle_equal(device->target, target)) {
        return ODGX_BAD_OBJECT;
    }
    *view = target;
    return ODGX_OK;
}

static ODGX_STATUS od3d11_pack_color(const float color[4], uint32_t *packed)
{
    uint32_t i;
    uint32_t result = 0u;
    if (color == NULL || packed == NULL) {
        return ODGX_BAD_ARGUMENT;
    }
    for (i = 0u; i < 4u; ++i) {
        float value = color[i];
        uint32_t channel;
        if (!(value == value)) {
            return ODGX_BAD_ARGUMENT;
        }
        if (value <= 0.0f) {
            channel = 0u;
        } else if (value >= 1.0f) {
            channel = 255u;
        } else {
            channel = (uint32_t)(value * 255.0f + 0.5f);
        }
        result |= channel << (i * 8u);
    }
    *packed = result;
    return ODGX_OK;
}

ODGX_STATUS Od3D11ClearRenderTargetView(OD3D11_DEVICE *device,
                                        ODGX_HANDLE view,
                                        const float color[4])
{
    ODGX_REQUEST request = {0};
    ODGX_STATUS status;
    uint32_t packed;
    if (device == NULL || device->initialized == 0u ||
        !od3d11_handle_equal(device->target, view)) {
        return ODGX_BAD_OBJECT;
    }
    status = od3d11_pack_color(color, &packed);
    if (status != ODGX_OK) {
        return status;
    }
    od3d11_request(device, &request, ODGX_OP_CLEAR);
    request.object = view;
    request.a = packed;
    return od3d11_call(device, &request, NULL);
}

ODGX_STATUS Od3D11BindVertexBuffer(OD3D11_DEVICE *device,
                                   ODGX_HANDLE vertices, uint32_t stride,
                                   uint32_t offset)
{
    if (device == NULL || device->initialized == 0u ||
        !od3d11_handle_equal(device->vertices, vertices)) {
        return ODGX_BAD_OBJECT;
    }
    if (stride != OD3D11_VERTEX_STRIDE || offset != 0u) {
        return ODGX_UNSUPPORTED;
    }
    device->bound_vertices = vertices;
    return ODGX_OK;
}

ODGX_STATUS Od3D11BindShaders(OD3D11_DEVICE *device,
                              ODGX_HANDLE vertex_shader,
                              ODGX_HANDLE pixel_shader)
{
    if (device == NULL || device->initialized == 0u ||
        !od3d11_handle_equal(device->vertex_shader, vertex_shader) ||
        !od3d11_handle_equal(device->pixel_shader, pixel_shader)) {
        return ODGX_BAD_OBJECT;
    }
    device->bound_vertex_shader = vertex_shader;
    device->bound_pixel_shader = pixel_shader;
    return ODGX_OK;
}

ODGX_STATUS Od3D11Draw(OD3D11_DEVICE *device, uint32_t vertex_count,
                       uint32_t start_vertex)
{
    ODGX_REQUEST request = {0};
    if (device == NULL || device->initialized == 0u ||
        device->target.id == 0u || device->vertices.id == 0u ||
        device->vertex_shader.id == 0u || device->pixel_shader.id == 0u ||
        !od3d11_handle_equal(device->bound_vertices, device->vertices) ||
        !od3d11_handle_equal(device->bound_vertex_shader, device->vertex_shader) ||
        !od3d11_handle_equal(device->bound_pixel_shader, device->pixel_shader)) {
        return ODGX_BAD_STATE;
    }
    if (vertex_count != 3u || start_vertex != 0u) {
        return ODGX_UNSUPPORTED;
    }
    od3d11_request(device, &request, ODGX_OP_DRAW);
    request.object = device->target;
    request.a_handle = device->vertices;
    request.b_handle = device->vertex_shader;
    request.c_handle = device->pixel_shader;
    return od3d11_call(device, &request, NULL);
}

ODGX_STATUS Od3D11Present(OD3D11_DEVICE *device, ODGX_HANDLE target)
{
    ODGX_REQUEST request = {0};
    if (device == NULL || device->initialized == 0u ||
        !od3d11_handle_equal(device->target, target)) {
        return ODGX_BAD_OBJECT;
    }
    od3d11_request(device, &request, ODGX_OP_PRESENT);
    request.object = target;
    return od3d11_call(device, &request, NULL);
}
