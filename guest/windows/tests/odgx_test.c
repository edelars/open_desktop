#include "../drivers/display/src/odgx.h"
#include "../drivers/display/src/odgx_packet.h"
#include <string.h>

#define TEST_MAGIC 0x00u
#define TEST_VERSION 0x04u
#define TEST_STATE 0x08u
#define TEST_EPOCH 0x0cu
#define TEST_SELECT 0x10u
#define TEST_ACTION 0x18u
#define TEST_RESULT 0x1cu
#define TEST_SLOT 0x20u
#define TEST_FENCE 0x24u
#define TEST_STATUS 0x28u
#define TEST_ID 0x40u
#define TEST_OP 0x44u
#define TEST_OBJECT 0x48u
#define TEST_IMAGE 0x200000u
#define TEST_WIRE_PRESENT 7u
#define TEST_WORDS 8u

typedef struct {
    uint32_t regs[TEST_WORDS * 16u];
    uint32_t image[TEST_WORDS];
    uint32_t submitted_id;
    uint32_t submitted_op;
    uint32_t submitted_object;
    uint32_t ack_count;
    uint32_t image_count;
    uint32_t staged_bytes;
    uint32_t hold_submit;
    uint32_t reset_stuck;
    uint32_t reset_action_count;
    uint32_t mmio_reads;
    uint32_t mmio_writes;
    uint32_t image_word_reads;
    uint32_t image_callback_calls;
    uint32_t image_copy_offset;
    uint32_t image_copy_words;
    uint32_t image_offsets_valid;
    uint32_t mutate_image_epoch;
    uint32_t fail_image_ack;
    uint32_t published_words[TEST_WORDS];
    uint8_t *mutation_packet;
    uint32_t mutation_count;
    uint8_t staged_copy[ODGX_MAX_SHADER_BYTES];
    uint64_t ticks;
} TEST_BUS;

static uint64_t test_ticks(void *opaque);
static void test_wait(void *opaque);
static void test_image_ready(void *opaque, const uint32_t *pixels,
                             uint32_t width, uint32_t height, uint32_t stride);

static uint32_t test_read32(void *opaque, uint32_t offset)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    ++bus->mmio_reads;
    if (bus->mutation_packet != NULL && bus->mutation_count == 0u) {
        uint32_t i;
        for (i = 0u; i < 36u; ++i)
            bus->mutation_packet[ODGX_PACKET_HEADER_BYTES + i] = 0xffu;
        ++bus->mutation_count;
    }
    if (offset >= TEST_IMAGE && offset < TEST_IMAGE + sizeof(bus->image)) {
        uint32_t image_index = (offset - TEST_IMAGE) / 4u;
        if (offset != TEST_IMAGE + bus->image_word_reads * 4u) {
            bus->image_offsets_valid = 0u;
        }
        ++bus->image_word_reads;
        if (bus->mutate_image_epoch != 0u && bus->image_word_reads == 2u) {
            bus->regs[TEST_EPOCH / 4u] = 2u;
        }
        return bus->image[image_index];
    }
    return bus->regs[offset / 4u];
}

static void test_write32(void *opaque, uint32_t offset, uint32_t value)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    ++bus->mmio_writes;
    bus->regs[offset / 4u] = value;
    if (offset != TEST_ACTION) {
        return;
    }
    if (value == 1u) {
        bus->regs[TEST_STATE / 4u] = 1u;
        bus->regs[TEST_RESULT / 4u] = ODGX_OK;
    } else if (value == 2u) {
        bus->submitted_id = bus->regs[TEST_ID / 4u];
        bus->submitted_op = bus->regs[TEST_OP / 4u];
        bus->submitted_object = bus->regs[TEST_OBJECT / 4u];
        bus->regs[TEST_FENCE / 4u] = bus->submitted_id;
        bus->regs[TEST_SLOT / 4u] = bus->hold_submit != 0u ? 1u : 2u;
        bus->regs[TEST_STATUS / 4u] = ODGX_OK;
        bus->regs[TEST_RESULT / 4u] = ODGX_OK;
    } else if (value == 3u) {
        ++bus->ack_count;
        bus->regs[TEST_SLOT / 4u] = 0u;
        bus->regs[TEST_RESULT / 4u] =
            bus->fail_image_ack != 0u && bus->submitted_op == TEST_WIRE_PRESENT
                ? ODGX_DEVICE_LOST : ODGX_OK;
    } else if (value == 4u) {
        ++bus->reset_action_count;
        ++bus->regs[TEST_EPOCH / 4u];
        bus->regs[TEST_STATE / 4u] = bus->reset_stuck != 0u ? 3u : 0u;
        bus->regs[TEST_SLOT / 4u] = 0u;
        bus->regs[TEST_RESULT / 4u] = ODGX_OK;
    }
}

static void test_barrier(void *opaque)
{
    (void)opaque;
}

static void test_read_image32(void *opaque, uint32_t offset,
                              uint32_t *destination, uint32_t words)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    uint32_t i;
    ++bus->image_callback_calls;
    bus->image_copy_offset = offset;
    bus->image_copy_words = words;
    for (i = 0u; i < words; ++i) {
        destination[i] = test_read32(opaque, offset + i * 4u);
    }
}

static int test_stage_copy(void *opaque, uint64_t gpa, const void *source,
                           uint32_t bytes)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    (void)gpa;
    if (bytes > sizeof(bus->staged_copy)) return 0;
    if (bytes != 0u) memcpy(bus->staged_copy, source, bytes);
    bus->staged_bytes = bytes;
    return 1;
}

static void test_put_le32(uint8_t *bytes, uint32_t offset, uint32_t value)
{
    bytes[offset] = (uint8_t)value;
    bytes[offset + 1u] = (uint8_t)(value >> 8);
    bytes[offset + 2u] = (uint8_t)(value >> 16);
    bytes[offset + 3u] = (uint8_t)(value >> 24);
}

static uint32_t test_get_le32(const uint8_t *bytes, uint32_t offset)
{
    return (uint32_t)bytes[offset] |
           ((uint32_t)bytes[offset + 1u] << 8) |
           ((uint32_t)bytes[offset + 2u] << 16) |
           ((uint32_t)bytes[offset + 3u] << 24);
}

static void test_packet_begin(uint8_t *packet, uint32_t call_id,
                              uint32_t operation, uint32_t epoch,
                              const uint8_t *payload, uint32_t payload_bytes)
{
    uint32_t total_bytes = ODGX_PACKET_HEADER_BYTES + payload_bytes;
    memset(packet, 0, total_bytes);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_MAGIC, ODGX_PACKET_MAGIC_REQUEST);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_VERSION, ODGX_PACKET_VERSION);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_TOTAL_BYTES, total_bytes);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_CALL_ID, call_id);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OPERATION, operation);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_EPOCH, epoch);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_DATA_BYTES, payload_bytes);
    if (payload_bytes != 0u) {
        memcpy(packet + ODGX_PACKET_HEADER_BYTES, payload, payload_bytes);
    }
}

static int test_packet_codec_bytes(void)
{
    static const uint32_t words[18] = {
        ODGX_PACKET_MAGIC_REQUEST, 0x11223344u, 72u, 0x55667788u,
        0x99aabbccu, 0xddeeff00u, 0x01020304u, 0x05060708u,
        0x09101112u, 0x13141516u, 0x17181920u, 0x21222324u,
        0x25262728u, 0x29303132u, 0x33343536u, 0x37383940u,
        0x41424344u, 0u
    };
    uint8_t expected[ODGX_PACKET_HEADER_BYTES];
    uint8_t encoded[ODGX_PACKET_HEADER_BYTES];
    uint32_t index;
    memset(expected, 0, sizeof(expected));
    memset(encoded, 0, sizeof(encoded));
    for (index = 0u; index < 18u; ++index) {
        test_put_le32(expected, index * 4u, words[index]);
        OdGxPacketPutU32(encoded, index * 4u, words[index]);
    }
    if (memcmp(encoded, expected, sizeof(expected)) != 0) return 1;
    for (index = 0u; index < 18u; ++index) {
        if (test_get_le32(expected, index * 4u) != words[index] ||
            OdGxPacketGetU32(encoded, index * 4u) != words[index]) return 2;
    }
    return 0;
}

static int test_packet_transport(void)
{
    TEST_BUS bus = {0};
    ODGX_CONTEXT context;
    ODGX_IO io = {0};
    uint8_t packet[ODGX_PACKET_MAX_BYTES];
    uint8_t reply[ODGX_PACKET_REPLY_BYTES + 4u];
    uint8_t expected_reply[ODGX_PACKET_REPLY_BYTES];
    uint8_t vertex_payload[36] = {0};
    static uint32_t scratch[ODGX_MAX_IMAGE_WORDS];
    uint32_t reads_before;
    uint32_t writes_before;
    uint32_t index;
    uint32_t result;

    result = (uint32_t)test_packet_codec_bytes();
    if (result != 0u) return 30u + result;
    bus.regs[TEST_MAGIC / 4u] = 0x5847444fu;
    bus.regs[TEST_VERSION / 4u] = ODGX_VERSION;
    bus.regs[TEST_EPOCH / 4u] = 1u;
    io.context = &bus;
    io.read32 = test_read32;
    io.write32 = test_write32;
    io.barrier = test_barrier;
    io.stage_copy = test_stage_copy;
    io.staging_gpa = 0x100000u;
    io.staging_bytes = ODGX_MAX_SHADER_BYTES;
    io.ticks = test_ticks;
    io.wait = test_wait;
    io.timeout_ticks = 100u;
    io.image_ready = test_image_ready;
    if (!OdGxInit(&context, &io, 0x1234u)) return 33u;

    test_packet_begin(packet, 1u, ODGX_OP_OPEN, 1u, NULL, 0u);
    memset(reply, 0xa5, sizeof(reply));
    reads_before = bus.mmio_reads;
    writes_before = bus.mmio_writes;
    if (OdGxExecutePacket(&context, 0x9999u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before ||
        context.packet_last_call_id != 0u) return 34u;
    for (index = 0u; index < sizeof(reply); ++index)
        if (reply[index] != 0xa5u) return 35u;

    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES - 1u, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before ||
        context.packet_last_call_id != 0u) return 36u;
    if (OdGxExecutePacket(&context, 0x1234u, packet,
                          ODGX_PACKET_HEADER_BYTES - 1u, reply,
                          ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 37u;
    if (OdGxExecutePacket(&context, 0x1234u, packet,
                          ODGX_PACKET_MAX_BYTES + 1u, reply,
                          ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 50u;

    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_VERSION, 2u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 38u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_VERSION, ODGX_PACKET_VERSION);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_C, 1u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 39u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_C, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_ID, 7u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 51u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_ID, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OPERATION, 0xffffu);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 40u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OPERATION, ODGX_OP_OPEN);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_TOTAL_BYTES, ODGX_PACKET_HEADER_BYTES + 1u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 41u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_TOTAL_BYTES, ODGX_PACKET_HEADER_BYTES);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_DATA_BYTES, 1u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before)
        return 52u;
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_DATA_BYTES, 0u);

    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != ODGX_PACKET_REPLY_BYTES ||
        context.packet_last_call_id != 1u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_MAGIC) != ODGX_PACKET_MAGIC_REPLY ||
        test_get_le32(reply, ODGX_PACKET_REPLY_VERSION) != ODGX_PACKET_VERSION ||
        test_get_le32(reply, ODGX_PACKET_REPLY_TOTAL_BYTES) != ODGX_PACKET_REPLY_BYTES ||
        test_get_le32(reply, ODGX_PACKET_REPLY_CALL_ID) != 1u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_OPERATION) != ODGX_OP_OPEN ||
        test_get_le32(reply, ODGX_PACKET_REPLY_STATUS) != ODGX_OK ||
        test_get_le32(reply, ODGX_PACKET_REPLY_RESULT_EPOCH) != 1u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_FENCE) != 0u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_HANDLE_ID) != 0u ||
        reply[ODGX_PACKET_REPLY_BYTES] != 0xa5u) return 42u;
    memset(expected_reply, 0, sizeof(expected_reply));
    test_put_le32(expected_reply, 0u, ODGX_PACKET_MAGIC_REPLY);
    test_put_le32(expected_reply, 4u, ODGX_PACKET_VERSION);
    test_put_le32(expected_reply, 8u, ODGX_PACKET_REPLY_BYTES);
    test_put_le32(expected_reply, 12u, 1u);
    test_put_le32(expected_reply, 16u, ODGX_OP_OPEN);
    test_put_le32(expected_reply, 20u, ODGX_OK);
    test_put_le32(expected_reply, 24u, 1u);
    if (memcmp(reply, expected_reply, sizeof(expected_reply)) != 0) return 53u;

    test_packet_begin(packet, 1u, ODGX_OP_OPEN, 1u, NULL, 0u);
    reads_before = bus.mmio_reads;
    writes_before = bus.mmio_writes;
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before ||
        context.packet_last_call_id != 1u) return 43u;
    test_packet_begin(packet, 3u, ODGX_OP_TARGET, 1u, NULL, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A, 2u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B, 2u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        context.packet_last_call_id != 1u) return 44u;

    test_packet_begin(packet, 2u, ODGX_OP_TARGET, 2u, NULL, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A, 2u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B, 2u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != ODGX_PACKET_REPLY_BYTES ||
        test_get_le32(reply, ODGX_PACKET_REPLY_STATUS) != ODGX_STALE_EPOCH ||
        context.packet_last_call_id != 2u) return 45u;
    reads_before = bus.mmio_reads;
    writes_before = bus.mmio_writes;
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != 0u ||
        bus.mmio_reads != reads_before || bus.mmio_writes != writes_before ||
        context.packet_last_call_id != 2u) return 46u;

    test_packet_begin(packet, 3u, ODGX_OP_TARGET, 1u, NULL, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_A, 2u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_B, 2u);
    memset(reply, 0xa5, sizeof(reply));
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != ODGX_PACKET_REPLY_BYTES ||
        context.packet_last_call_id != 3u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_STATUS) != ODGX_OK ||
        test_get_le32(reply, ODGX_PACKET_REPLY_HANDLE_EPOCH) != 1u ||
        test_get_le32(reply, ODGX_PACKET_REPLY_HANDLE_ID) != 1u ||
        reply[ODGX_PACKET_REPLY_BYTES] != 0xa5u) return 47u;

    test_packet_begin(packet, 4u, ODGX_OP_VERTICES, 1u,
                      vertex_payload, sizeof(vertex_payload));
    bus.mutation_packet = packet;
    bus.mutation_count = 0u;
    if (OdGxExecutePacket(&context, 0x1234u, packet,
                          ODGX_PACKET_HEADER_BYTES + sizeof(vertex_payload),
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != ODGX_PACKET_REPLY_BYTES ||
        bus.mutation_count != 1u || bus.staged_bytes != sizeof(vertex_payload) ||
        memcmp(bus.staged_copy, vertex_payload, sizeof(vertex_payload)) != 0 ||
        context.packet_last_call_id != 4u) return 48u;
    bus.mutation_packet = NULL;

    test_packet_begin(packet, 5u, ODGX_OP_PRESENT, 1u, NULL, 0u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_EPOCH, 99u);
    OdGxPacketPutU32(packet, ODGX_PACKET_REQ_OBJECT_ID, 1u);
    if (OdGxExecutePacket(&context, 0x1234u, packet, ODGX_PACKET_HEADER_BYTES,
                          reply, ODGX_PACKET_REPLY_BYTES, scratch,
                          ODGX_MAX_IMAGE_WORDS) != ODGX_PACKET_REPLY_BYTES ||
        test_get_le32(reply, ODGX_PACKET_REPLY_STATUS) != ODGX_BAD_OBJECT ||
        context.packet_last_call_id != 5u) return 49u;
    return 0;
}

static uint64_t test_ticks(void *opaque)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    return bus->ticks++;
}

static void test_wait(void *opaque)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    ++bus->ticks;
}

static void test_image_ready(void *opaque, const uint32_t *pixels,
                             uint32_t width, uint32_t height, uint32_t stride)
{
    TEST_BUS *bus = (TEST_BUS *)opaque;
    if (width == 2u && height == 2u && stride == 8u) {
        uint32_t i;
        for (i = 0u; i < width * height; ++i) {
            bus->published_words[i] = pixels[i];
        }
        ++bus->image_count;
    }
}

static int test_image_copy_case(uint32_t use_callback, uint32_t mutate_epoch,
                                uint32_t fail_ack)
{
    TEST_BUS bus = {0};
    ODGX_CONTEXT context;
    ODGX_IO io = {0};
    ODGX_REQUEST request = {0};
    uint32_t scratch[5] = {0xdead0001u, 0xdead0002u,
                           0xdead0003u, 0xdead0004u, 0xfeedc0deu};
    uint32_t i;
    uint32_t should_succeed = mutate_epoch == 0u && fail_ack == 0u;
    int execute_result;

    bus.regs[TEST_MAGIC / 4u] = 0x5847444fu;
    bus.regs[TEST_VERSION / 4u] = ODGX_VERSION;
    bus.regs[TEST_EPOCH / 4u] = 1u;
    bus.image[0] = 0x00191970u;
    bus.image[1] = 0x10101010u;
    bus.image[2] = 0x20202020u;
    bus.image[3] = 0x30303030u;
    bus.image_offsets_valid = 1u;
    io.context = &bus;
    io.read32 = test_read32;
    io.write32 = test_write32;
    io.barrier = test_barrier;
    io.stage_copy = test_stage_copy;
    io.staging_gpa = 0x100000u;
    io.staging_bytes = ODGX_MAX_SHADER_BYTES;
    io.ticks = test_ticks;
    io.wait = test_wait;
    io.timeout_ticks = 100u;
    io.image_ready = test_image_ready;
    io.read_image32 = use_callback != 0u ? test_read_image32 : NULL;
    if (!OdGxInit(&context, &io, 0x1234u)) return 1;

    request.operation = ODGX_OP_OPEN;
    request.epoch = 1u;
    if (!OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u) ||
        request.status != ODGX_OK) return 2;
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_TARGET;
    request.epoch = 1u;
    request.a = 2u;
    request.b = 2u;
    if (!OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u) ||
        request.status != ODGX_OK || bus.ack_count != 1u) return 3;

    if (mutate_epoch == 0u && fail_ack == 0u) {
        request = (ODGX_REQUEST){0};
        request.operation = ODGX_OP_PRESENT;
        request.epoch = 1u;
        request.object = (ODGX_HANDLE){1u, 1u};
        if (OdGxExecute(&context, 0x1234u, &request, NULL, scratch, 3u) ||
            request.status != ODGX_BAD_ARGUMENT || bus.ack_count != 1u ||
            bus.image_word_reads != 0u || bus.image_callback_calls != 0u ||
            bus.image_count != 0u) return 4;
    }

    bus.mutate_image_epoch = mutate_epoch;
    bus.fail_image_ack = fail_ack;
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_PRESENT;
    request.epoch = 1u;
    request.object = (ODGX_HANDLE){1u, 1u};
    execute_result = OdGxExecute(&context, 0x1234u, &request, NULL,
                                 scratch, 4u);
    if ((execute_result != 0) != (should_succeed != 0u) ||
        request.status != (should_succeed != 0u ? ODGX_OK : ODGX_DEVICE_LOST))
        return 5;
    if (bus.image_word_reads != 4u || bus.image_offsets_valid == 0u ||
        bus.image_count != (mutate_epoch == 0u && fail_ack == 0u ? 1u : 0u))
        return 6;
    if (use_callback != 0u &&
        (bus.image_callback_calls != 1u || bus.image_copy_offset != TEST_IMAGE ||
         bus.image_copy_words != 4u)) return 7;
    if (use_callback == 0u && bus.image_callback_calls != 0u) return 8;
    if (mutate_epoch == 0u && fail_ack == 0u) {
        if (bus.ack_count != 2u || scratch[0] != bus.image[0] ||
            scratch[1] != bus.image[1] || scratch[2] != bus.image[2] ||
            scratch[3] != bus.image[3] || scratch[4] != 0xfeedc0deu)
            return 9;
        for (i = 0u; i < 4u; ++i) {
            if (bus.published_words[i] != bus.image[i]) return 10;
        }
    } else {
        if (bus.ack_count != (mutate_epoch != 0u ? 1u : 2u) ||
            bus.image_count != 0u) return 11;
        for (i = 0u; i < 4u; ++i) {
            if (scratch[i] != 0u) return 12;
        }
        if (scratch[4] != 0xfeedc0deu) return 13;
    }
    return 0;
}

int main(void)
{
    TEST_BUS bus = {0};
    ODGX_CONTEXT context;
    ODGX_IO io = {0};
    ODGX_REQUEST request = {0};
    uint32_t scratch[4] = {0};
    int result;

    result = test_image_copy_case(0u, 0u, 0u);
    if (result != 0) return 40 + result;
    result = test_image_copy_case(1u, 0u, 0u);
    if (result != 0) return 60 + result;
    result = test_image_copy_case(0u, 1u, 0u);
    if (result != 0) return 80 + result;
    result = test_image_copy_case(1u, 1u, 0u);
    if (result != 0) return 100 + result;
    result = test_image_copy_case(0u, 0u, 1u);
    if (result != 0) return 120 + result;
    result = test_image_copy_case(1u, 0u, 1u);
    if (result != 0) return 140 + result;

    bus.regs[TEST_MAGIC / 4u] = 0x5847444fu;
    bus.regs[TEST_VERSION / 4u] = ODGX_VERSION;
    bus.regs[TEST_EPOCH / 4u] = 1u;
    bus.image[0] = 0x00191970u;
    bus.image[1] = 0x00191970u;
    bus.image[2] = 0x00191970u;
    bus.image[3] = 0x00191970u;
    io.context = &bus;
    io.read32 = test_read32;
    io.write32 = test_write32;
    io.barrier = test_barrier;
    io.stage_copy = test_stage_copy;
    io.staging_gpa = 0x100000u;
    io.staging_bytes = ODGX_MAX_SHADER_BYTES;
    io.ticks = test_ticks;
    io.wait = test_wait;
    io.timeout_ticks = 100u;
    io.image_ready = test_image_ready;
    if (!OdGxInit(&context, &io, 0x1234u)) {
        return 1;
    }

    request.operation = ODGX_OP_OPEN;
    request.epoch = 1u;
    result = OdGxExecute(&context, 0x9999u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_NOT_OWNER) {
        return 2;
    }
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK || request.result_epoch != 1u) {
        return 3;
    }
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_BAD_STATE) {
        return 8;
    }

    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_TARGET;
    request.epoch = 1u;
    request.a = 2u;
    request.b = 2u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK || request.result_handle.id != 1u ||
        request.result_handle.epoch != 1u || bus.submitted_object != 1u ||
        bus.ack_count != 1u) {
        return 4;
    }

    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_PRESENT;
    request.epoch = 1u;
    request.object = (ODGX_HANDLE){1u, 1u};
    result = OdGxExecute(&context, 0x1234u, &request, NULL, scratch, 4u);
    if (!result || request.status != ODGX_OK || request.result_bytes != 16u ||
        request.result_stride != 8u || bus.image_count != 1u ||
        bus.ack_count != 2u) {
        return 5;
    }

    bus.hold_submit = 1u;
    io.timeout_ticks = 2u;
    context.io.timeout_ticks = 2u;
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_CLEAR;
    request.epoch = 1u;
    request.object = (ODGX_HANDLE){1u, 1u};
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_TIMEOUT || context.pending_active == 0u ||
        bus.ack_count != 2u) {
        return 6;
    }
    request.operation = ODGX_OP_PRESENT;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, scratch, 4u);
    if (result || request.status != ODGX_BUSY) {
        return 9;
    }

    bus.regs[TEST_SLOT / 4u] = 2u;
    bus.reset_stuck = 1u;
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_RESET;
    request.epoch = 1u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_TIMEOUT || context.pending_active != 0u ||
        context.reset_inflight == 0u || context.epoch != 2u ||
        bus.ack_count != 3u || bus.reset_action_count != 1u) {
        return 10;
    }
    request.operation = ODGX_OP_OPEN;
    request.epoch = 2u;
    bus.regs[TEST_STATE / 4u] = 0u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_BAD_STATE ||
        bus.regs[TEST_STATE / 4u] != 0u || bus.reset_action_count != 1u) {
        return 16;
    }
    request.operation = ODGX_OP_RESET;
    request.epoch = 1u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK || request.result_epoch != 2u ||
        request.fence != 0u || bus.reset_action_count != 1u) {
        return 11;
    }

    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_OPEN;
    request.epoch = 2u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK || request.result_epoch != 2u) {
        return 12;
    }
    bus.reset_stuck = 0u;
    if (OdGxStop(&context, 0x9999u)) {
        return 13;
    }
    if (!OdGxStop(&context, 0x1234u) || context.owner_token != 0x1234u ||
        context.opened != 0u || bus.regs[TEST_STATE / 4u] != 0u) {
        return 14;
    }
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_OPEN;
    request.epoch = 3u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK || request.result_epoch != 3u) {
        return 15;
    }
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_CLEAR;
    request.epoch = 3u;
    request.object = (ODGX_HANDLE){1u, 1u};
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_BAD_OBJECT || context.opened == 0u) {
        return 17;
    }
    {
        uint32_t actions_before_external_reset = bus.reset_action_count;
        bus.regs[TEST_EPOCH / 4u] = 4u;
        bus.regs[TEST_STATE / 4u] = 0u;
        if (!OdGxStop(&context, 0x1234u) || context.opened != 0u ||
            context.pending_active != 0u || bus.reset_action_count != actions_before_external_reset) {
            return 18;
        }
    }
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_OPEN;
    request.epoch = 4u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (!result || request.status != ODGX_OK) {
        return 19;
    }
    bus.regs[TEST_EPOCH / 4u] = 5u;
    bus.regs[TEST_STATE / 4u] = 0u;
    request = (ODGX_REQUEST){0};
    request.operation = ODGX_OP_RESET;
    request.epoch = 4u;
    result = OdGxExecute(&context, 0x1234u, &request, NULL, NULL, 0u);
    if (result || request.status != ODGX_STALE_EPOCH || context.opened != 0u ||
        context.target_id != 0u || context.epoch != 5u) {
        return 20;
    }
    if (!OdGxStop(&context, 0x1234u)) {
        return 7;
    }
    result = (uint32_t)test_packet_transport();
    if (result != 0u) return (int)result;
    return 0;
}
