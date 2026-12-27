#include "odgx.h"
#include "odgx_packet.h"

#define GX_MAGIC 0x00u
#define GX_VERSION 0x04u
#define GX_STATE 0x08u
#define GX_EPOCH 0x0cu
#define GX_SELECT 0x10u
#define GX_EXPECT 0x14u
#define GX_ACTION 0x18u
#define GX_RESULT 0x1cu
#define GX_SLOT 0x20u
#define GX_FENCE 0x24u
#define GX_STATUS 0x28u
#define GX_FAULT 0x2cu
#define GX_ID 0x40u
#define GX_OP 0x44u
#define GX_OBJECT 0x48u
#define GX_A 0x4cu
#define GX_B 0x50u
#define GX_C 0x54u
#define GX_GPA_LO 0x58u
#define GX_GPA_HI 0x5cu
#define GX_BYTES 0x60u
#define GX_IMAGE 0x200000u

#define GX_EXPECTED_MAGIC 0x5847444fu
#define GX_STATE_OFF 0u
#define GX_STATE_READY 1u
#define GX_STATE_LOST 2u
#define GX_STATE_RESETTING 3u
#define GX_STATE_DISABLED 4u
#define GX_SLOT_EMPTY 0u
#define GX_SLOT_DONE 2u
#define GX_ACTION_OPEN 1u
#define GX_ACTION_SUBMIT 2u
#define GX_ACTION_ACK 3u
#define GX_ACTION_RESET 4u
#define GX_WIRE_TARGET 1u
#define GX_WIRE_VERTICES 2u
#define GX_WIRE_VERTEX_SHADER 3u
#define GX_WIRE_PIXEL_SHADER 4u
#define GX_WIRE_CLEAR 5u
#define GX_WIRE_DRAW 6u
#define GX_WIRE_PRESENT 7u
#define GX_WIRE_DESTROY 8u
#define GX_MAX_ID UINT32_MAX
#define GX_MAX_SPINS 1000000u

static uint32_t gx_read(ODGX_CONTEXT *context, uint32_t offset)
{
    return context->io.read32(context->io.context, offset);
}

static void gx_read_image(ODGX_CONTEXT *context, uint32_t *destination,
                          uint32_t words)
{
    uint32_t i;
    if (context->io.read_image32 != NULL) {
        context->io.read_image32(context->io.context, GX_IMAGE, destination,
                                 words);
        return;
    }
    for (i = 0u; i < words; ++i) {
        destination[i] = gx_read(context, GX_IMAGE + i * 4u);
    }
}

static void gx_write(ODGX_CONTEXT *context, uint32_t offset, uint32_t value)
{
    context->io.write32(context->io.context, offset, value);
}

static void gx_barrier(ODGX_CONTEXT *context)
{
    context->io.barrier(context->io.context);
}

static int gx_handle_is_zero(ODGX_HANDLE handle)
{
    return handle.epoch == 0u && handle.id == 0u;
}

static int gx_handle_matches(ODGX_CONTEXT *context, ODGX_HANDLE handle,
                             uint32_t id)
{
    return id != 0u && handle.epoch == context->epoch && handle.id == id;
}

static void gx_clear_result(ODGX_REQUEST *request, uint32_t status)
{
    request->status = status;
    request->result_epoch = 0u;
    request->fence = 0u;
    request->result_handle = (ODGX_HANDLE){0u, 0u};
    request->result_width = 0u;
    request->result_height = 0u;
    request->result_stride = 0u;
    request->result_bytes = 0u;
}

static uint32_t gx_device_status(uint32_t status)
{
    return status <= ODGX_DEVICE_LOST ? status : ODGX_DEVICE_LOST;
}

static int gx_owner_ok(const ODGX_CONTEXT *context, uint64_t owner_token)
{
    return context != NULL && context->initialized != 0u &&
           owner_token != 0u && owner_token == context->owner_token;
}

static void gx_clear_session(ODGX_CONTEXT *context, uint32_t epoch)
{
    context->opened = 0u;
    context->epoch = epoch;
    context->last_id = 0u;
    context->target_id = 0u;
    context->vertices_id = 0u;
    context->vertex_shader_id = 0u;
    context->pixel_shader_id = 0u;
    context->target_width = 0u;
    context->target_height = 0u;
    context->pending_active = 0u;
    context->pending_timed_out = 0u;
    context->pending_id = 0u;
    context->pending_epoch = 0u;
    context->pending_operation = 0u;
    context->reset_inflight = 0u;
    context->reset_old_epoch = 0u;
    context->reset_epoch = 0u;
}

static int gx_wait_done(ODGX_CONTEXT *context, uint32_t epoch,
                        uint32_t fence, uint32_t *status)
{
    uint64_t start = context->io.ticks(context->io.context);
    uint32_t spins;
    for (spins = 0u; spins < GX_MAX_SPINS; ++spins) {
        uint32_t current_epoch = gx_read(context, GX_EPOCH);
        uint32_t slot;
        if (current_epoch != epoch) {
            return ODGX_DEVICE_LOST;
        }
        slot = gx_read(context, GX_SLOT);
        gx_barrier(context);
        if (slot == GX_SLOT_DONE) {
            if (gx_read(context, GX_EPOCH) != epoch ||
                gx_read(context, GX_FENCE) != fence) {
                return ODGX_DEVICE_LOST;
            }
            *status = gx_device_status(gx_read(context, GX_STATUS));
            return ODGX_OK;
        }
        if (slot != 1u || gx_read(context, GX_FENCE) != fence) {
            return ODGX_DEVICE_LOST;
        }
        if ((uint64_t)(context->io.ticks(context->io.context) - start) >=
            context->io.timeout_ticks) {
            return ODGX_TIMEOUT;
        }
        context->io.wait(context->io.context);
    }
    return ODGX_TIMEOUT;
}

static int gx_validate_vertices(const uint8_t *bytes, uint32_t length)
{
    uint32_t i;
    if (bytes == NULL || length != 36u) {
        return 0;
    }
    for (i = 0u; i < 9u; ++i) {
        uint32_t bits = (uint32_t)bytes[i * 4u] |
                        ((uint32_t)bytes[i * 4u + 1u] << 8) |
                        ((uint32_t)bytes[i * 4u + 2u] << 16) |
                        ((uint32_t)bytes[i * 4u + 3u] << 24);
        uint32_t exponent = (bits >> 23) & 0xffu;
        uint32_t magnitude = bits & 0x7fffffffu;
        if (exponent == 0xffu || (exponent == 0u && (bits & 0x7fffffu) != 0u)) {
            return 0;
        }
        if (i % 3u < 2u) {
            if (magnitude > 0x3f800000u) {
                return 0;
            }
        } else if ((magnitude != 0u && (bits & 0x80000000u) != 0u) ||
                   magnitude > 0x3f800000u) {
            return 0;
        }
    }
    return 1;
}

static uint32_t gx_validate_request(ODGX_CONTEXT *context,
                                    const ODGX_REQUEST *request,
                                    const void *payload,
                                    uint32_t *wire_op,
                                    uint32_t *wire_object,
                                    uint32_t *wire_a,
                                    uint32_t *wire_b,
                                    uint32_t *wire_c)
{
    *wire_op = 0u;
    *wire_object = 0u;
    *wire_a = 0u;
    *wire_b = 0u;
    *wire_c = 0u;
    switch (request->operation) {
    case ODGX_OP_TARGET:
        if (!gx_handle_is_zero(request->object) ||
            !gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) || request->c != 0u ||
            request->data_bytes != 0u || request->a == 0u || request->b == 0u) {
            return ODGX_BAD_ARGUMENT;
        }
        if (request->a > ODGX_MAX_WIDTH || request->b > ODGX_MAX_HEIGHT) {
            return ODGX_LIMIT;
        }
        *wire_op = GX_WIRE_TARGET;
        *wire_a = request->a;
        *wire_b = request->b;
        return ODGX_OK;
    case ODGX_OP_VERTICES:
    case ODGX_OP_VERTEX_SHADER:
    case ODGX_OP_PIXEL_SHADER:
        if (!gx_handle_is_zero(request->object) ||
            !gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) || request->a != 0u ||
            request->b != 0u || request->c != 0u || payload == NULL) {
            return ODGX_BAD_ARGUMENT;
        }
        if (request->operation == ODGX_OP_VERTICES) {
            if (request->data_bytes != 36u) {
                return ODGX_BAD_ARGUMENT;
            }
            if (!gx_validate_vertices((const uint8_t *)payload,
                                      request->data_bytes)) {
                return ODGX_BAD_ARGUMENT;
            }
            *wire_op = GX_WIRE_VERTICES;
        } else {
            if (request->data_bytes < 12u ||
                (request->data_bytes & 3u) != 0u) {
                return ODGX_BAD_ARGUMENT;
            }
            if (request->data_bytes > ODGX_MAX_SHADER_BYTES) {
                return ODGX_LIMIT;
            }
            *wire_op = request->operation == ODGX_OP_VERTEX_SHADER
                           ? GX_WIRE_VERTEX_SHADER
                           : GX_WIRE_PIXEL_SHADER;
        }
        return ODGX_OK;
    case ODGX_OP_CLEAR:
        if (!gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) ||
            !gx_handle_matches(context, request->object, context->target_id) ||
            request->data_bytes != 0u || request->b != 0u || request->c != 0u) {
            return ODGX_BAD_OBJECT;
        }
        *wire_op = GX_WIRE_CLEAR;
        *wire_object = request->object.id;
        *wire_a = request->a;
        return ODGX_OK;
    case ODGX_OP_DRAW:
        if (!gx_handle_matches(context, request->object, context->target_id) ||
            !gx_handle_matches(context, request->a_handle, context->vertices_id) ||
            !gx_handle_matches(context, request->b_handle,
                               context->vertex_shader_id) ||
            !gx_handle_matches(context, request->c_handle,
                               context->pixel_shader_id) ||
            request->a != 0u || request->b != 0u || request->c != 0u ||
            request->data_bytes != 0u) {
            return ODGX_BAD_OBJECT;
        }
        *wire_op = GX_WIRE_DRAW;
        *wire_object = request->object.id;
        *wire_a = request->a_handle.id;
        *wire_b = request->b_handle.id;
        *wire_c = request->c_handle.id;
        return ODGX_OK;
    case ODGX_OP_PRESENT:
        if (!gx_handle_matches(context, request->object, context->target_id) ||
            !gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) || request->a != 0u ||
            request->b != 0u || request->c != 0u || request->data_bytes != 0u) {
            return ODGX_BAD_OBJECT;
        }
        *wire_op = GX_WIRE_PRESENT;
        *wire_object = request->object.id;
        return ODGX_OK;
    case ODGX_OP_DESTROY:
        if (!gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) || request->a != 0u ||
            request->b != 0u || request->c != 0u || request->data_bytes != 0u) {
            return ODGX_BAD_ARGUMENT;
        }
        if (request->object.epoch != context->epoch ||
            request->object.id == 0u ||
            (request->object.id != context->target_id &&
             request->object.id != context->vertices_id &&
             request->object.id != context->vertex_shader_id &&
             request->object.id != context->pixel_shader_id)) {
            return ODGX_BAD_OBJECT;
        }
        *wire_op = GX_WIRE_DESTROY;
        *wire_object = request->object.id;
        return ODGX_OK;
    default:
        return ODGX_BAD_COMMAND;
    }
}

static void gx_commit_resource(ODGX_CONTEXT *context, ODGX_REQUEST *request,
                               uint32_t wire_op, uint32_t fence)
{
    if (wire_op == GX_WIRE_TARGET) {
        context->target_id = fence;
        context->target_width = request->a;
        context->target_height = request->b;
    } else if (wire_op == GX_WIRE_VERTICES) {
        context->vertices_id = fence;
    } else if (wire_op == GX_WIRE_VERTEX_SHADER) {
        context->vertex_shader_id = fence;
    } else if (wire_op == GX_WIRE_PIXEL_SHADER) {
        context->pixel_shader_id = fence;
    } else if (wire_op == GX_WIRE_DESTROY) {
        if (request->object.id == context->target_id) {
            context->target_id = 0u;
            context->target_width = 0u;
            context->target_height = 0u;
        } else if (request->object.id == context->vertices_id) {
            context->vertices_id = 0u;
        } else if (request->object.id == context->vertex_shader_id) {
            context->vertex_shader_id = 0u;
        } else if (request->object.id == context->pixel_shader_id) {
            context->pixel_shader_id = 0u;
        }
    }
}

int OdGxInit(ODGX_CONTEXT *context, const ODGX_IO *io, uint64_t owner_token)
{
    uint32_t i;
    volatile uint8_t *context_bytes;
    if (context == NULL || io == NULL || owner_token == 0u ||
        io->read32 == NULL || io->write32 == NULL || io->barrier == NULL ||
        io->stage_copy == NULL || io->ticks == NULL || io->wait == NULL ||
        io->image_ready == NULL || io->timeout_ticks == 0u ||
        io->staging_bytes < ODGX_MAX_SHADER_BYTES ||
        io->staging_gpa > UINT64_MAX - io->staging_bytes ||
        (io->staging_gpa & 3u) != 0u) {
        return 0;
    }
    context_bytes = (volatile uint8_t *)context;
    for (i = 0u; i < (uint32_t)sizeof(*context); ++i) {
        context_bytes[i] = 0u;
    }
    context->io = *io;
    context->owner_token = owner_token;
    context->initialized = 1u;
    return 1;
}

static int gx_ack(ODGX_CONTEXT *context, uint32_t epoch, uint32_t fence)
{
    gx_write(context, GX_EXPECT, epoch);
    gx_write(context, 0x34u, fence);
    gx_barrier(context);
    gx_write(context, GX_ACTION, GX_ACTION_ACK);
    gx_barrier(context);
    return gx_device_status(gx_read(context, GX_RESULT)) == ODGX_OK &&
           gx_read(context, GX_EPOCH) == epoch &&
           gx_read(context, GX_SLOT) == GX_SLOT_EMPTY;
}

static int gx_reconcile_pending(ODGX_CONTEXT *context)
{
    uint32_t terminal_status;
    int result;
    if (context->pending_active == 0u) {
        return ODGX_OK;
    }
    if (gx_read(context, GX_EPOCH) != context->pending_epoch) {
        gx_clear_session(context, gx_read(context, GX_EPOCH));
        return ODGX_DEVICE_LOST;
    }
    result = gx_wait_done(context, context->pending_epoch, context->pending_id,
                          &terminal_status);
    if (result != ODGX_OK) {
        context->pending_timed_out = 1u;
        return result;
    }
    if (!gx_ack(context, context->pending_epoch, context->pending_id)) {
        return ODGX_DEVICE_LOST;
    }
    context->last_id = context->pending_id;
    context->pending_active = 0u;
    context->pending_timed_out = 0u;
    context->pending_id = 0u;
    context->pending_epoch = 0u;
    context->pending_operation = 0u;
    return ODGX_OK;
}

static int gx_finish_reset(ODGX_CONTEXT *context, uint32_t old_epoch)
{
    uint64_t start;
    uint32_t spins;
    int result;
    if (context->reset_inflight == 0u) {
        if (old_epoch != context->epoch) {
            return ODGX_STALE_EPOCH;
        }
        if (gx_read(context, GX_EPOCH) != old_epoch) {
            gx_clear_session(context, gx_read(context, GX_EPOCH));
            return ODGX_STALE_EPOCH;
        }
        result = gx_reconcile_pending(context);
        if (result != ODGX_OK) {
            return result;
        }
        if (gx_read(context, GX_SLOT) != GX_SLOT_EMPTY) {
            return ODGX_BUSY;
        }
        gx_write(context, GX_EXPECT, old_epoch);
        gx_barrier(context);
        gx_write(context, GX_ACTION, GX_ACTION_RESET);
        gx_barrier(context);
        result = gx_device_status(gx_read(context, GX_RESULT));
        if (result != ODGX_OK) {
            if (gx_read(context, GX_STATE) == GX_STATE_DISABLED) {
                context->opened = 0u;
                context->target_id = 0u;
                context->vertices_id = 0u;
                context->vertex_shader_id = 0u;
                context->pixel_shader_id = 0u;
                context->target_width = 0u;
                context->target_height = 0u;
                return gx_device_status(gx_read(context, GX_FAULT));
            }
            return result;
        }
        context->reset_old_epoch = old_epoch;
        context->reset_epoch = gx_read(context, GX_EPOCH);
        if (old_epoch == UINT32_MAX || context->reset_epoch != old_epoch + 1u) {
            context->reset_inflight = 0u;
            context->opened = 0u;
            return ODGX_DEVICE_LOST;
        }
        context->reset_inflight = 1u;
        context->epoch = context->reset_epoch;
        context->opened = 0u;
        context->last_id = 0u;
        context->target_id = 0u;
        context->vertices_id = 0u;
        context->vertex_shader_id = 0u;
        context->pixel_shader_id = 0u;
        context->target_width = 0u;
        context->target_height = 0u;
    } else if (old_epoch != context->reset_old_epoch) {
        return ODGX_STALE_EPOCH;
    }

    start = context->io.ticks(context->io.context);
    for (spins = 0u; spins < GX_MAX_SPINS; ++spins) {
        uint32_t state = gx_read(context, GX_STATE);
        if (gx_read(context, GX_EPOCH) != context->reset_epoch) {
            gx_clear_session(context, gx_read(context, GX_EPOCH));
            return ODGX_DEVICE_LOST;
        }
        if (state == GX_STATE_OFF) {
            context->reset_inflight = 0u;
            return ODGX_OK;
        }
        if (state == GX_STATE_DISABLED) {
            context->reset_inflight = 0u;
            return gx_device_status(gx_read(context, GX_FAULT));
        }
        if (state != GX_STATE_RESETTING) {
            context->reset_inflight = 0u;
            return ODGX_DEVICE_LOST;
        }
        if ((uint64_t)(context->io.ticks(context->io.context) - start) >=
            context->io.timeout_ticks) {
            return ODGX_TIMEOUT;
        }
        context->io.wait(context->io.context);
    }
    return ODGX_TIMEOUT;
}

int OdGxStop(ODGX_CONTEXT *context, uint64_t owner_token)
{
    if (!gx_owner_ok(context, owner_token) || context->in_call != 0u) {
        return 0;
    }
    if (context->opened == 0u && context->reset_inflight == 0u) {
        return 1;
    }
    context->in_call = 1u;
    {
        if (context->reset_inflight == 0u &&
            gx_read(context, GX_EPOCH) != context->epoch) {
            gx_clear_session(context, gx_read(context, GX_EPOCH));
            context->in_call = 0u;
            return 1;
        }
        uint32_t old_epoch = context->reset_inflight != 0u
                                 ? context->reset_old_epoch
                                 : context->epoch;
        int result = gx_finish_reset(context, old_epoch);
        context->in_call = 0u;
        return result == ODGX_OK;
    }
}

static int gx_execute_locked(ODGX_CONTEXT *context, ODGX_REQUEST *request,
                             const void *payload,
                             uint32_t *image_scratch,
                             uint32_t image_scratch_words)
{
    uint32_t result = ODGX_INVALID_CONTEXT;
    uint32_t wire_op = 0u;
    uint32_t wire_object = 0u;
    uint32_t wire_a = 0u;
    uint32_t wire_b = 0u;
    uint32_t wire_c = 0u;
    uint32_t id;
    uint32_t fence;
    uint32_t terminal_status;
    uint32_t i;
    int accepted = 0;
    int image_copied = 0;
    if (request == NULL) {
        return 0;
    }
    gx_clear_result(request, ODGX_INVALID_CONTEXT);
    if (request->operation == ODGX_OP_OPEN) {
        if (context->reset_inflight != 0u) {
            result = ODGX_BAD_STATE;
            goto done;
        }
        if (context->opened != 0u) {
            result = ODGX_BAD_STATE;
            goto done;
        }
        if (request->epoch == 0u) {
            result = ODGX_BAD_ARGUMENT;
            goto done;
        }
        if (gx_read(context, GX_MAGIC) != GX_EXPECTED_MAGIC ||
            gx_read(context, GX_VERSION) != ODGX_VERSION) {
            result = ODGX_BAD_VERSION;
            goto done;
        }
        if (gx_read(context, GX_EPOCH) != request->epoch) {
            result = ODGX_STALE_EPOCH;
            goto done;
        }
        if (gx_read(context, GX_STATE) != GX_STATE_OFF) {
            result = ODGX_BAD_STATE;
            goto done;
        }
        gx_write(context, GX_SELECT, ODGX_VERSION);
        gx_write(context, GX_EXPECT, request->epoch);
        gx_barrier(context);
        gx_write(context, GX_ACTION, GX_ACTION_OPEN);
        gx_barrier(context);
        result = gx_device_status(gx_read(context, GX_RESULT));
        if (result != ODGX_OK || gx_read(context, GX_STATE) != GX_STATE_READY ||
            gx_read(context, GX_EPOCH) != request->epoch) {
            if (result == ODGX_OK) {
                result = ODGX_DEVICE_LOST;
            }
            goto done;
        }
        context->epoch = request->epoch;
        context->last_id = 0u;
        context->opened = 1u;
        request->result_epoch = context->epoch;
        goto done;
    }
    if (request->operation == ODGX_OP_RESET) {
        if (!gx_handle_is_zero(request->object) ||
            !gx_handle_is_zero(request->a_handle) ||
            !gx_handle_is_zero(request->b_handle) ||
            !gx_handle_is_zero(request->c_handle) || request->a != 0u ||
            request->b != 0u || request->c != 0u || request->data_bytes != 0u) {
            result = ODGX_BAD_ARGUMENT;
            goto done;
        }
        if (context->reset_inflight != 0u) {
            result = gx_finish_reset(context, request->epoch);
        } else if (context->opened == 0u) {
            result = ODGX_BAD_STATE;
        } else {
            result = gx_finish_reset(context, request->epoch);
        }
        if (result == ODGX_OK) {
            request->result_epoch = context->epoch;
        }
        goto done;
    }
    if (context->opened == 0u || context->reset_inflight != 0u) {
        result = ODGX_BAD_STATE;
        goto done;
    }
    if (request->epoch != context->epoch) {
        result = ODGX_STALE_EPOCH;
        goto done;
    }
    if (gx_read(context, GX_EPOCH) != context->epoch) {
        gx_clear_session(context, gx_read(context, GX_EPOCH));
        result = ODGX_STALE_EPOCH;
        goto done;
    }
    if (context->pending_active != 0u) {
        result = ODGX_BUSY;
        goto done;
    }
    if (gx_read(context, GX_STATE) != GX_STATE_READY) {
        result = gx_read(context, GX_STATE) == GX_STATE_LOST
                     ? gx_device_status(gx_read(context, GX_FAULT))
                     : ODGX_BAD_STATE;
        goto done;
    }
    if (gx_read(context, GX_SLOT) != GX_SLOT_EMPTY) {
        result = ODGX_BUSY;
        goto done;
    }
    if (context->last_id == GX_MAX_ID) {
        result = ODGX_LIMIT;
        goto done;
    }
    result = gx_validate_request(context, request, payload, &wire_op,
                                 &wire_object, &wire_a, &wire_b, &wire_c);
    if (result != ODGX_OK) {
        goto done;
    }
    if ((wire_op == GX_WIRE_TARGET && context->target_id != 0u) ||
        (wire_op == GX_WIRE_VERTICES && context->vertices_id != 0u) ||
        (wire_op == GX_WIRE_VERTEX_SHADER && context->vertex_shader_id != 0u) ||
        (wire_op == GX_WIRE_PIXEL_SHADER && context->pixel_shader_id != 0u)) {
        result = ODGX_LIMIT;
        goto done;
    }
    id = context->last_id + 1u;
    if (wire_op == GX_WIRE_TARGET || wire_op == GX_WIRE_VERTICES ||
        wire_op == GX_WIRE_VERTEX_SHADER || wire_op == GX_WIRE_PIXEL_SHADER) {
        wire_object = id;
    }
    if (wire_op == GX_WIRE_PRESENT) {
        uint32_t words = context->target_width * context->target_height;
        if (image_scratch == NULL || image_scratch_words < words) {
            result = ODGX_BAD_ARGUMENT;
            goto done;
        }
    }
    if (request->data_bytes != 0u) {
        if (request->data_bytes > context->io.staging_bytes) {
            result = ODGX_LIMIT;
            goto done;
        }
        if (!context->io.stage_copy(context->io.context,
                                    context->io.staging_gpa, payload,
                                    request->data_bytes)) {
            result = ODGX_NO_MEMORY;
            goto done;
        }
    }
    gx_write(context, GX_EXPECT, context->epoch);
    gx_write(context, GX_ID, id);
    gx_write(context, GX_OP, wire_op);
    gx_write(context, GX_OBJECT, wire_object);
    gx_write(context, GX_A, wire_a);
    gx_write(context, GX_B, wire_b);
    gx_write(context, GX_C, wire_c);
    gx_write(context, GX_GPA_LO, request->data_bytes != 0u
                                     ? (uint32_t)context->io.staging_gpa
                                     : 0u);
    gx_write(context, GX_GPA_HI, request->data_bytes != 0u
                                     ? (uint32_t)(context->io.staging_gpa >> 32)
                                     : 0u);
    gx_write(context, GX_BYTES, request->data_bytes);
    gx_barrier(context);
    gx_write(context, GX_ACTION, GX_ACTION_SUBMIT);
    gx_barrier(context);
    result = gx_device_status(gx_read(context, GX_RESULT));
    if (result != ODGX_OK) {
        goto done;
    }
    accepted = 1;
    fence = gx_read(context, GX_FENCE);
    context->pending_active = 1u;
    context->pending_timed_out = 0u;
    context->pending_id = id;
    context->pending_epoch = context->epoch;
    context->pending_operation = wire_op;
    if (fence != id || gx_read(context, GX_EPOCH) != context->epoch) {
        result = ODGX_DEVICE_LOST;
        goto done;
    }
    result = gx_wait_done(context, context->epoch, fence, &terminal_status);
    if (result != ODGX_OK) {
        goto done;
    }
    if (gx_read(context, GX_EPOCH) != context->epoch ||
        gx_read(context, GX_SLOT) != GX_SLOT_DONE ||
        gx_read(context, GX_FENCE) != fence) {
        result = ODGX_DEVICE_LOST;
        goto done;
    }
    if (terminal_status == ODGX_OK && wire_op == GX_WIRE_PRESENT) {
        uint32_t words = context->target_width * context->target_height;
        if (words > ODGX_MAX_IMAGE_WORDS) {
            result = ODGX_LIMIT;
            goto done;
        }
        gx_read_image(context, image_scratch, words);
        image_copied = 1;
        gx_barrier(context);
        if (gx_read(context, GX_EPOCH) != context->epoch ||
            gx_read(context, GX_SLOT) != GX_SLOT_DONE ||
            gx_read(context, GX_FENCE) != fence) {
            for (i = 0u; i < words; ++i) {
                image_scratch[i] = 0u;
            }
            image_copied = 0;
            result = ODGX_DEVICE_LOST;
            goto done;
        }
    }
    gx_write(context, GX_EXPECT, context->epoch);
    gx_write(context, 0x34u, fence);
    gx_barrier(context);
    gx_write(context, GX_ACTION, GX_ACTION_ACK);
    gx_barrier(context);
    result = gx_device_status(gx_read(context, GX_RESULT));
    if (result != ODGX_OK || gx_read(context, GX_EPOCH) != context->epoch ||
        gx_read(context, GX_SLOT) != GX_SLOT_EMPTY) {
        if (image_copied != 0) {
            for (i = 0u; i < context->target_width * context->target_height; ++i) {
                image_scratch[i] = 0u;
            }
        }
        result = result == ODGX_OK ? ODGX_DEVICE_LOST : result;
        goto done;
    }
    context->last_id = id;
    context->pending_active = 0u;
    context->pending_timed_out = 0u;
    context->pending_id = 0u;
    context->pending_epoch = 0u;
    context->pending_operation = 0u;
    if (terminal_status != ODGX_OK) {
        result = terminal_status;
        goto done;
    }
    gx_commit_resource(context, request, wire_op, fence);
    if (wire_op == GX_WIRE_PRESENT) {
        context->io.image_ready(context->io.context, image_scratch,
                                context->target_width, context->target_height,
                                context->target_width * 4u);
    }
    result = ODGX_OK;

done:
    if (accepted != 0 && context->last_id < id) {
        context->last_id = id;
    }
    gx_clear_result(request, result);
    if (result == ODGX_OK) {
        request->result_epoch = context->epoch;
        request->fence = (request->operation == ODGX_OP_OPEN ||
                          request->operation == ODGX_OP_RESET) ? 0u : id;
        if (request->operation == ODGX_OP_TARGET ||
            request->operation == ODGX_OP_VERTICES ||
            request->operation == ODGX_OP_VERTEX_SHADER ||
            request->operation == ODGX_OP_PIXEL_SHADER) {
            request->result_handle = (ODGX_HANDLE){context->epoch, id};
        }
        if (request->operation == ODGX_OP_PRESENT) {
            request->result_width = context->target_width;
            request->result_height = context->target_height;
            request->result_stride = context->target_width * 4u;
            request->result_bytes = context->target_width * context->target_height * 4u;
        }
    }
    return result == ODGX_OK;
}

int OdGxExecute(ODGX_CONTEXT *context, uint64_t owner_token,
                ODGX_REQUEST *request, const void *payload,
                uint32_t *image_scratch, uint32_t image_scratch_words)
{
    int result;
    if (request == NULL) {
        return 0;
    }
    gx_clear_result(request, ODGX_INVALID_CONTEXT);
    if (!gx_owner_ok(context, owner_token)) {
        gx_clear_result(request, context != NULL && context->initialized != 0u
                                    ? ODGX_NOT_OWNER
                                    : ODGX_INVALID_CONTEXT);
        return 0;
    }
    if (context->in_call != 0u) {
        gx_clear_result(request, ODGX_BUSY);
        return 0;
    }
    context->in_call = 1u;
    result = gx_execute_locked(context, request, payload, image_scratch,
                               image_scratch_words);
    context->in_call = 0u;
    return result;
}

static void gx_packet_decode_request(const uint8_t *packet,
                                     ODGX_REQUEST *request)
{
    request->operation = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_OPERATION);
    request->status = ODGX_OK;
    request->epoch = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_EPOCH);
    request->object.epoch = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_OBJECT_EPOCH);
    request->object.id = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_OBJECT_ID);
    request->a_handle.epoch =
        OdGxPacketGetU32(packet, ODGX_PACKET_REQ_A_HANDLE_EPOCH);
    request->a_handle.id = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_A_HANDLE_ID);
    request->b_handle.epoch =
        OdGxPacketGetU32(packet, ODGX_PACKET_REQ_B_HANDLE_EPOCH);
    request->b_handle.id = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_B_HANDLE_ID);
    request->c_handle.epoch =
        OdGxPacketGetU32(packet, ODGX_PACKET_REQ_C_HANDLE_EPOCH);
    request->c_handle.id = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_C_HANDLE_ID);
    request->a = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_A);
    request->b = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_B);
    request->c = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_C);
    request->data_bytes = OdGxPacketGetU32(packet, ODGX_PACKET_REQ_DATA_BYTES);
    request->result_epoch = 0u;
    request->fence = 0u;
    request->result_handle = (ODGX_HANDLE){0u, 0u};
    request->result_width = 0u;
    request->result_height = 0u;
    request->result_stride = 0u;
    request->result_bytes = 0u;
}

static int gx_packet_shape_valid(const ODGX_REQUEST *request)
{
    int zero_handles = gx_handle_is_zero(request->object) &&
                       gx_handle_is_zero(request->a_handle) &&
                       gx_handle_is_zero(request->b_handle) &&
                       gx_handle_is_zero(request->c_handle);
    int zero_tail_handles = gx_handle_is_zero(request->a_handle) &&
                            gx_handle_is_zero(request->b_handle) &&
                            gx_handle_is_zero(request->c_handle);
    if (request->epoch == 0u) {
        return 0;
    }
    switch (request->operation) {
    case ODGX_OP_OPEN:
    case ODGX_OP_RESET:
        return zero_handles && request->a == 0u &&
               request->b == 0u && request->c == 0u &&
               request->data_bytes == 0u;
    case ODGX_OP_TARGET:
        return zero_handles && request->c == 0u && request->data_bytes == 0u;
    case ODGX_OP_VERTICES:
        return zero_handles && request->a == 0u && request->b == 0u &&
               request->c == 0u && request->data_bytes == 36u;
    case ODGX_OP_VERTEX_SHADER:
    case ODGX_OP_PIXEL_SHADER:
        return zero_handles && request->a == 0u && request->b == 0u &&
               request->c == 0u && request->data_bytes >= 12u &&
               request->data_bytes <= ODGX_MAX_SHADER_BYTES &&
               (request->data_bytes & 3u) == 0u;
    case ODGX_OP_CLEAR:
        return zero_tail_handles && request->b == 0u && request->c == 0u &&
               request->data_bytes == 0u;
    case ODGX_OP_DRAW:
        return request->a == 0u && request->b == 0u && request->c == 0u &&
               request->data_bytes == 0u;
    case ODGX_OP_PRESENT:
    case ODGX_OP_DESTROY:
        return zero_tail_handles && request->a == 0u && request->b == 0u &&
               request->c == 0u && request->data_bytes == 0u;
    default:
        return 0;
    }
}

static void gx_packet_encode_reply(uint8_t *packet, uint32_t call_id,
                                   const ODGX_REQUEST *request)
{
    uint32_t i;
    for (i = 0u; i < ODGX_PACKET_REPLY_BYTES; ++i) {
        packet[i] = 0u;
    }
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_MAGIC, ODGX_PACKET_MAGIC_REPLY);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_VERSION, ODGX_PACKET_VERSION);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_TOTAL_BYTES,
                     ODGX_PACKET_REPLY_BYTES);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_CALL_ID, call_id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_OPERATION, request->operation);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_STATUS, request->status);
    if (request->status != ODGX_OK) {
        return;
    }
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_RESULT_EPOCH,
                     request->result_epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_FENCE, request->fence);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_HANDLE_EPOCH,
                     request->result_handle.epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_HANDLE_ID,
                     request->result_handle.id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_WIDTH, request->result_width);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_HEIGHT, request->result_height);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_STRIDE, request->result_stride);
    OdGxPacketPutU32(packet, ODGX_PACKET_REPLY_DATA_BYTES, request->result_bytes);
}

uint32_t OdGxExecutePacket(ODGX_CONTEXT *context, uint64_t owner_token,
                           const uint8_t *input, uint32_t input_bytes,
                           uint8_t *output, uint32_t output_capacity,
                           uint32_t *image_scratch,
                           uint32_t image_scratch_words)
{
    ODGX_REQUEST request;
    uint32_t call_id;
    uint32_t data_bytes;
    uint32_t i;
    if (input == NULL || output == NULL ||
        input_bytes < ODGX_PACKET_HEADER_BYTES ||
        input_bytes > ODGX_PACKET_MAX_BYTES ||
        output_capacity < ODGX_PACKET_REPLY_BYTES ||
        !gx_owner_ok(context, owner_token) || context->in_call != 0u) {
        return 0u;
    }

    /* Take a bounded kernel-owned snapshot before reading any request field. */
    context->in_call = 1u;
    for (i = 0u; i < input_bytes; ++i) {
        context->packet_snapshot[i] = input[i];
    }
    if (OdGxPacketGetU32(context->packet_snapshot, ODGX_PACKET_REQ_MAGIC) !=
            ODGX_PACKET_MAGIC_REQUEST ||
        OdGxPacketGetU32(context->packet_snapshot, ODGX_PACKET_REQ_VERSION) !=
            ODGX_PACKET_VERSION ||
        OdGxPacketGetU32(context->packet_snapshot,
                         ODGX_PACKET_REQ_TOTAL_BYTES) != input_bytes) {
        context->in_call = 0u;
        return 0u;
    }
    data_bytes = OdGxPacketGetU32(context->packet_snapshot,
                                  ODGX_PACKET_REQ_DATA_BYTES);
    if (data_bytes > ODGX_PACKET_MAX_PAYLOAD_BYTES ||
        data_bytes != input_bytes - ODGX_PACKET_HEADER_BYTES) {
        context->in_call = 0u;
        return 0u;
    }
    call_id = OdGxPacketGetU32(context->packet_snapshot,
                               ODGX_PACKET_REQ_CALL_ID);
    if (context->packet_last_call_id == UINT32_MAX ||
        call_id != context->packet_last_call_id + 1u) {
        context->in_call = 0u;
        return 0u;
    }
    gx_packet_decode_request(context->packet_snapshot, &request);
    if (!gx_packet_shape_valid(&request)) {
        context->in_call = 0u;
        return 0u;
    }
    (void)gx_execute_locked(context, &request,
                            data_bytes != 0u
                                ? context->packet_snapshot + ODGX_PACKET_HEADER_BYTES
                                : NULL,
                            image_scratch, image_scratch_words);
    context->packet_last_call_id = call_id;
    gx_packet_encode_reply(output, call_id, &request);
    context->in_call = 0u;
    return ODGX_PACKET_REPLY_BYTES;
}
