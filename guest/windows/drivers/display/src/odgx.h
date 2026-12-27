#ifndef ODGX_H
#define ODGX_H

#include <stddef.h>
#include <stdint.h>
#include "odgx_packet.h"

#define ODGX_VERSION 0x00010000u
#define ODGX_MAX_WIDTH 800u
#define ODGX_MAX_HEIGHT 600u
#define ODGX_MAX_IMAGE_WORDS (ODGX_MAX_WIDTH * ODGX_MAX_HEIGHT)
#define ODGX_MAX_SHADER_BYTES ODGX_PACKET_MAX_PAYLOAD_BYTES
#define ODGX_PACKET_HEADER_BYTES 72u
#define ODGX_PACKET_REPLY_BYTES 56u
#define ODGX_PACKET_MAX_BYTES (ODGX_PACKET_HEADER_BYTES + ODGX_PACKET_MAX_PAYLOAD_BYTES)

typedef struct {
    uint32_t epoch;
    uint32_t id;
} ODGX_HANDLE;

typedef enum {
    ODGX_OP_OPEN = 1,
    ODGX_OP_TARGET = 2,
    ODGX_OP_VERTICES = 3,
    ODGX_OP_VERTEX_SHADER = 4,
    ODGX_OP_PIXEL_SHADER = 5,
    ODGX_OP_CLEAR = 6,
    ODGX_OP_DRAW = 7,
    ODGX_OP_PRESENT = 8,
    ODGX_OP_DESTROY = 9,
    ODGX_OP_RESET = 10
} ODGX_OPERATION;

typedef enum {
    ODGX_OK = 0,
    ODGX_BAD_VERSION = 1,
    ODGX_BAD_STATE = 2,
    ODGX_STALE_EPOCH = 3,
    ODGX_BUSY = 4,
    ODGX_BAD_ID = 5,
    ODGX_BAD_COMMAND = 6,
    ODGX_BAD_ARGUMENT = 7,
    ODGX_BAD_ADDRESS = 8,
    ODGX_BAD_OBJECT = 9,
    ODGX_LIMIT = 10,
    ODGX_UNSUPPORTED = 11,
    ODGX_MALFORMED = 12,
    ODGX_COMPILE = 13,
    ODGX_NO_MEMORY = 14,
    ODGX_TIMEOUT = 15,
    ODGX_DEVICE_LOST = 16,
    ODGX_NOT_OWNER = 17,
    ODGX_INVALID_CONTEXT = 18
} ODGX_STATUS;

/* Internal decoded command and result used by the KMD semantics. This structure
 * is never a wire representation; packet fields are read and written by offset. */
typedef struct {
    uint32_t operation;
    uint32_t status;
    uint32_t epoch;
    ODGX_HANDLE object;
    ODGX_HANDLE a_handle;
    ODGX_HANDLE b_handle;
    ODGX_HANDLE c_handle;
    uint32_t a;
    uint32_t b;
    uint32_t c;
    uint32_t data_bytes;
    uint32_t result_epoch;
    uint32_t fence;
    ODGX_HANDLE result_handle;
    uint32_t result_width;
    uint32_t result_height;
    uint32_t result_stride;
    uint32_t result_bytes;
} ODGX_REQUEST;

typedef struct {
    void *context;
    uint32_t (*read32)(void *context, uint32_t offset);
    void (*write32)(void *context, uint32_t offset, uint32_t value);
    void (*barrier)(void *context);
    /* Copies into one KMD-reserved, contiguous ordinary-RAM staging region. */
    int (*stage_copy)(void *context, uint64_t gpa, const void *source,
                      uint32_t bytes);
    uint64_t staging_gpa;
    uint32_t staging_bytes;
    /* Monotonic ticks and a bounded wait primitive supplied by the adapter. */
    uint64_t (*ticks)(void *context);
    void (*wait)(void *context);
    uint64_t timeout_ticks;
    /* Called only after IMAGE was validated, copied to scratch, and ACKed. */
    void (*image_ready)(void *context, const uint32_t *scratch,
                        uint32_t width, uint32_t height, uint32_t stride);
    /* Optional exact sequential 32-bit reads from the IMAGE aperture. */
    void (*read_image32)(void *context, uint32_t offset,
                         uint32_t *destination, uint32_t words);
} ODGX_IO;

/* One context has one owner token and one synchronous caller at a time. The
 * adapter serializes calls and supplies kernel-owned copies as payload bytes. */
typedef struct {
    ODGX_IO io;
    uint64_t owner_token;
    uint32_t initialized;
    uint32_t opened;
    uint32_t epoch;
    uint32_t last_id;
    uint32_t target_id;
    uint32_t vertices_id;
    uint32_t vertex_shader_id;
    uint32_t pixel_shader_id;
    uint32_t target_width;
    uint32_t target_height;
    uint32_t pending_active;
    uint32_t pending_timed_out;
    uint32_t pending_id;
    uint32_t pending_epoch;
    uint32_t pending_operation;
    uint32_t reset_inflight;
    uint32_t reset_old_epoch;
    uint32_t reset_epoch;
    uint32_t in_call;
    uint32_t packet_last_call_id;
    uint8_t packet_snapshot[ODGX_PACKET_MAX_BYTES];
} ODGX_CONTEXT;

int OdGxInit(ODGX_CONTEXT *context, const ODGX_IO *io, uint64_t owner_token);
int OdGxStop(ODGX_CONTEXT *context, uint64_t owner_token);
uint32_t OdGxExecutePacket(ODGX_CONTEXT *context, uint64_t owner_token,
                           const uint8_t *input, uint32_t input_bytes,
                           uint8_t *output, uint32_t output_capacity,
                           uint32_t *image_scratch,
                           uint32_t image_scratch_words);
/* Internal KMD entry used by direct kernel tests. Packet transports use
 * OdGxExecutePacket. payload is a KMD-owned copy. */
int OdGxExecute(ODGX_CONTEXT *context, uint64_t owner_token,
                ODGX_REQUEST *request, const void *payload,
                uint32_t *image_scratch, uint32_t image_scratch_words);

#endif
