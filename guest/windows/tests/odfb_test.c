#include "../drivers/display/src/odfb.h"
#include <stdio.h>

#define TEST_FB_SIZE 0x02400000u
#define TEST_FB_BASE 0x00000000f8000000ull
#define TEST_S1_FB_BASE 0x00000000f4000000ull
#define TEST_SECOND_BASE 0x300u
#define TEST_S1_MODE_COMMIT (TEST_SECOND_BASE + TEST_MODE_COMMIT)
#define TEST_S1_STATUS (TEST_SECOND_BASE + TEST_STATUS)
#define TEST_S1_ACTIVE_WIDTH (TEST_SECOND_BASE + TEST_ACTIVE_WIDTH)
#define TEST_S1_ACTIVE_HEIGHT (TEST_SECOND_BASE + TEST_ACTIVE_HEIGHT)
#define TEST_S1_ACTIVE_FORMAT (TEST_SECOND_BASE + TEST_ACTIVE_FORMAT)
#define TEST_S1_STRIDE (TEST_SECOND_BASE + TEST_STRIDE)
#define TEST_S1_FRAME_GENERATION (TEST_SECOND_BASE + TEST_FRAME_GENERATION)
#define TEST_S1_DISABLED 4u
#define TEST_REG_WORDS 1024u
#define TEST_GUARD_WORDS 4u
#define TEST_ID 0x000u
#define TEST_VERSION 0x004u
#define TEST_CAPS 0x008u
#define TEST_MAX_WIDTH 0x00cu
#define TEST_MAX_HEIGHT 0x010u
#define TEST_FORMATS 0x014u
#define TEST_FB_BASE_LO 0x018u
#define TEST_FB_BASE_HI 0x01cu
#define TEST_FB_SIZE_REG 0x020u
#define TEST_WIDTH 0x040u
#define TEST_HEIGHT 0x044u
#define TEST_FORMAT 0x048u
#define TEST_MODE_COMMIT 0x04cu
#define TEST_ACTIVE_WIDTH 0x060u
#define TEST_ACTIVE_HEIGHT 0x064u
#define TEST_ACTIVE_FORMAT 0x068u
#define TEST_STRIDE 0x06cu
#define TEST_STATUS 0x070u
#define TEST_FRAME_GENERATION 0x080u
#define TEST_DRIVER_PROTOCOLS 0x100u
#define TEST_DRIVER_PROTOCOL 0x104u
#define TEST_EVENT_STATUS 0x108u
#define TEST_MODE_COUNT 0x110u
#define TEST_EVENT_PENDING 0x140u
#define TEST_EVENT_CAPACITY 0x144u
#define TEST_EVENT_POP 0x148u
#define TEST_EVENT_SEQ_LO 0x150u
#define TEST_EVENT_SEQ_HI 0x154u
#define TEST_EVENT_TYPE 0x158u
#define TEST_EVENT_ARG0 0x160u
#define TEST_EVENT_ARG1 0x164u
#define TEST_EVENT_ARG2 0x168u
#define TEST_EVENT_ARG3 0x16cu
#define TEST_RESPONSE_SEQ_LO 0x180u
#define TEST_RESPONSE_SEQ_HI 0x184u
#define TEST_REQUEST_RESPONSE 0x188u
#define TEST_MODE_TABLE 0x400u
#define TEST_CURSOR_MAX_WIDTH 0x200u
#define TEST_CURSOR_MAX_HEIGHT 0x204u
#define TEST_CURSOR_FORMATS 0x208u
#define TEST_CURSOR_STATUS 0x20cu
#define TEST_CURSOR_WIDTH 0x210u
#define TEST_CURSOR_HEIGHT 0x214u
#define TEST_CURSOR_FORMAT 0x218u
#define TEST_CURSOR_HOTSPOT 0x21cu
#define TEST_CURSOR_IMAGE_INDEX 0x220u
#define TEST_CURSOR_IMAGE_DATA 0x224u
#define TEST_CURSOR_IMAGE_COMMIT 0x228u
#define TEST_CURSOR_POSITION 0x230u
#define TEST_CURSOR_ENABLE 0x234u
#define TEST_STATUS_ACTIVE 1u
#define TEST_STATUS_FRAME_SINCE_COMMIT 2u
#define TEST_EVENT_MODE_REQUEST 1u
#define TEST_REPLY_ACCEPT 1u
#define TEST_REPLY_UNSUPPORTED 0x102u
#define TEST_EVENT_QUEUE_EMPTY 8u
#define TEST_EVENT_STALE_REQUEST 9u
#define TEST_PIXEL_COUNT (TEST_FB_SIZE / 4u)
#define TEST_SENTINEL 0xa55aa55au
#define TEST_MODE_COUNT_VALUE 14u

typedef struct {
    uint64_t sequence;
    uint32_t type;
    uint32_t args[4];
} TEST_EVENT;

typedef struct {
    uint32_t regs[TEST_REG_WORDS];
    TEST_EVENT queue[16];
    uint32_t queue_head;
    uint32_t queue_count;
    TEST_EVENT latch;
    uint64_t generation;
    uint64_t second_generation;
    uint32_t last_response;
    uint64_t last_response_sequence;
    uint32_t response_count;
    uint32_t responses[16];
    uint64_t response_sequences[16];
    uint32_t stale_next_response;
    uint32_t fail_next_response;
    uint32_t queue_empty_on_next_pop;
    uint32_t fail_commit;
    uint32_t cursor_disable_fail;
    uint32_t cursor_words[4096];
    uint32_t cursor_word_count;
    uint32_t barriers;
} TEST_DEVICE;

static uint32_t frame_storage[TEST_PIXEL_COUNT + 2u * TEST_GUARD_WORDS];
static uint32_t second_frame_storage[TEST_PIXEL_COUNT];
static uint8_t source_frame[(640u * 4u + 8u) * 480u];

#define CHECK(condition) do { if (!(condition)) return __LINE__; } while (0)

static uint32_t test_read(void *context, uint32_t offset)
{
    TEST_DEVICE *device = (TEST_DEVICE *)context;
    if (offset == TEST_EVENT_PENDING) {
        return device->queue_count - device->queue_head;
    }
    if (offset == TEST_EVENT_CAPACITY) {
        return 16u;
    }
    if (offset == TEST_EVENT_SEQ_LO) {
        return (uint32_t)device->latch.sequence;
    }
    if (offset == TEST_EVENT_SEQ_HI) {
        return (uint32_t)(device->latch.sequence >> 32);
    }
    if (offset == TEST_EVENT_TYPE) {
        return device->latch.type;
    }
    if (offset >= TEST_EVENT_ARG0 && offset <= TEST_EVENT_ARG3 &&
        (offset & 3u) == 0u) {
        return device->latch.args[(offset - TEST_EVENT_ARG0) / 4u];
    }
    if (offset == TEST_FRAME_GENERATION) {
        return (uint32_t)device->generation;
    }
    if (offset == TEST_S1_FRAME_GENERATION) {
        return (uint32_t)device->second_generation;
    }
    return device->regs[offset / 4u];
}

static void test_write(void *context, uint32_t offset, uint32_t value)
{
    TEST_DEVICE *device = (TEST_DEVICE *)context;
    uint32_t status;
    if (offset == TEST_DRIVER_PROTOCOL) {
        device->regs[offset / 4u] = value;
        if (value == 0u) {
            device->queue_head = 0u;
            device->queue_count = 0u;
            device->latch.sequence = 0u;
            device->latch.type = 0u;
            device->regs[TEST_EVENT_STATUS / 4u] = 0u;
        }
        return;
    }
    if (offset == TEST_S1_MODE_COMMIT) {
        if (value == 2u) {
            device->regs[TEST_S1_STATUS / 4u] = TEST_S1_DISABLED;
            device->regs[TEST_S1_ACTIVE_WIDTH / 4u] = 0u;
            device->regs[TEST_S1_ACTIVE_HEIGHT / 4u] = 0u;
            device->regs[TEST_S1_ACTIVE_FORMAT / 4u] = 0u;
            device->regs[TEST_S1_STRIDE / 4u] = 0u;
        } else if (value == 1u && device->fail_commit == 0u) {
            device->regs[TEST_S1_ACTIVE_WIDTH / 4u] = device->regs[(TEST_SECOND_BASE + TEST_WIDTH) / 4u];
            device->regs[TEST_S1_ACTIVE_HEIGHT / 4u] = device->regs[(TEST_SECOND_BASE + TEST_HEIGHT) / 4u];
            device->regs[TEST_S1_ACTIVE_FORMAT / 4u] = device->regs[(TEST_SECOND_BASE + TEST_FORMAT) / 4u];
            device->regs[TEST_S1_STRIDE / 4u] = device->regs[(TEST_SECOND_BASE + TEST_WIDTH) / 4u] * 4u;
            device->regs[TEST_S1_STATUS / 4u] = TEST_STATUS_ACTIVE;
        } else {
            device->regs[TEST_S1_STATUS / 4u] = 4u << 8;
        }
        return;
    }
    if (offset == TEST_S1_FRAME_GENERATION) {
        if ((device->regs[TEST_S1_STATUS / 4u] & TEST_STATUS_ACTIVE) != 0u) {
            ++device->second_generation;
            device->regs[TEST_S1_STATUS / 4u] |= TEST_STATUS_FRAME_SINCE_COMMIT;
        } else {
            device->regs[TEST_S1_STATUS / 4u] =
                (device->regs[TEST_S1_STATUS / 4u] & 0xff00ffffu) | (5u << 16);
        }
        return;
    }
    if (offset == TEST_MODE_COMMIT) {
        if (value != 1u || device->fail_commit != 0u) {
            device->regs[TEST_STATUS / 4u] =
                (device->regs[TEST_STATUS / 4u] & 0xff0000ffu) | (4u << 8);
            return;
        }
        device->regs[TEST_ACTIVE_WIDTH / 4u] = device->regs[TEST_WIDTH / 4u];
        device->regs[TEST_ACTIVE_HEIGHT / 4u] = device->regs[TEST_HEIGHT / 4u];
        device->regs[TEST_ACTIVE_FORMAT / 4u] = device->regs[TEST_FORMAT / 4u];
        device->regs[TEST_STRIDE / 4u] = device->regs[TEST_WIDTH / 4u] * 4u;
        device->regs[TEST_STATUS / 4u] = TEST_STATUS_ACTIVE;
        return;
    }
    if (offset == TEST_FRAME_GENERATION) {
        status = device->regs[TEST_STATUS / 4u];
        if ((status & TEST_STATUS_ACTIVE) != 0u) {
            ++device->generation;
            device->regs[TEST_STATUS / 4u] =
                (status & 0x0000ffffu) | TEST_STATUS_FRAME_SINCE_COMMIT;
        } else {
            device->regs[TEST_STATUS / 4u] =
                (status & 0xff00ffffu) | (5u << 16);
        }
        return;
    }
    if (offset == TEST_EVENT_POP) {
        if (value != 1u) {
            device->regs[TEST_EVENT_STATUS / 4u] = 4u;
        } else if (device->regs[TEST_DRIVER_PROTOCOL / 4u] == 0u) {
            device->regs[TEST_EVENT_STATUS / 4u] = 7u;
        } else if (device->queue_empty_on_next_pop != 0u) {
            device->queue_empty_on_next_pop = 0u;
            device->queue_head = device->queue_count;
            device->regs[TEST_EVENT_STATUS / 4u] = TEST_EVENT_QUEUE_EMPTY;
        } else if (device->queue_head == device->queue_count) {
            device->regs[TEST_EVENT_STATUS / 4u] = TEST_EVENT_QUEUE_EMPTY;
        } else {
            device->latch = device->queue[device->queue_head++];
            device->regs[TEST_EVENT_STATUS / 4u] = 0u;
        }
        return;
    }
    if (offset == TEST_REQUEST_RESPONSE) {
        if (device->stale_next_response != 0u) {
            device->stale_next_response = 0u;
            device->regs[TEST_EVENT_STATUS / 4u] = TEST_EVENT_STALE_REQUEST << 8;
        } else if (device->fail_next_response != 0u) {
            device->fail_next_response = 0u;
            device->regs[TEST_EVENT_STATUS / 4u] = 1u << 8;
        } else {
            device->last_response = value;
            device->last_response_sequence =
                ((uint64_t)device->regs[TEST_RESPONSE_SEQ_HI / 4u] << 32) |
                device->regs[TEST_RESPONSE_SEQ_LO / 4u];
            device->responses[device->response_count] = value;
            device->response_sequences[device->response_count] =
                device->last_response_sequence;
            ++device->response_count;
            device->regs[TEST_EVENT_STATUS / 4u] = 0u;
        }
        return;
    }
    if (offset == TEST_CURSOR_IMAGE_DATA) {
        uint32_t index = device->regs[TEST_CURSOR_IMAGE_INDEX / 4u];
        if (index >= 4096u) {
            device->regs[TEST_CURSOR_STATUS / 4u] = 0x0cu;
        } else {
            device->cursor_words[index] = value;
            ++device->cursor_word_count;
            device->regs[TEST_CURSOR_IMAGE_INDEX / 4u] = index + 1u;
            device->regs[TEST_CURSOR_STATUS / 4u] &= 0xffffff00u;
        }
        return;
    }
    if (offset == TEST_CURSOR_IMAGE_COMMIT) {
        device->regs[TEST_CURSOR_STATUS / 4u] &= 0xffff00ffu;
        return;
    }
    if (offset == TEST_CURSOR_POSITION) {
        device->regs[offset / 4u] = value;
        device->regs[TEST_CURSOR_STATUS / 4u] &= 0xff00ffffu;
        return;
    }
    if (offset == TEST_CURSOR_ENABLE) {
        if (value == 0u && device->cursor_disable_fail != 0u) {
            device->regs[TEST_CURSOR_STATUS / 4u] = 4u << 24;
            return;
        }
        device->regs[offset / 4u] = value;
        device->regs[TEST_CURSOR_STATUS / 4u] &= 0x00ffffffu;
        return;
    }
    if (offset == TEST_CURSOR_IMAGE_INDEX || offset == TEST_RESPONSE_SEQ_LO ||
        offset == TEST_RESPONSE_SEQ_HI || offset == TEST_WIDTH ||
        offset == TEST_HEIGHT || offset == TEST_FORMAT ||
        offset == TEST_CURSOR_WIDTH || offset == TEST_CURSOR_HEIGHT ||
        offset == TEST_CURSOR_FORMAT || offset == TEST_CURSOR_HOTSPOT ||
        (offset >= TEST_SECOND_BASE + TEST_WIDTH &&
         offset <= TEST_SECOND_BASE + TEST_FORMAT)) {
        device->regs[offset / 4u] = value;
    }
}

static void test_barrier(void *context)
{
    TEST_DEVICE *device = (TEST_DEVICE *)context;
    ++device->barriers;
}

static void test_device_init(TEST_DEVICE *fake, uint32_t caps)
{
    static const uint32_t modes[TEST_MODE_COUNT_VALUE][2] = {
        {640u, 480u}, {800u, 600u}, {1024u, 768u}, {1280u, 720u},
        {1280u, 800u}, {1280u, 1024u}, {1440u, 900u}, {1600u, 900u},
        {1680u, 1050u}, {1920u, 1080u}, {1920u, 1200u}, {2560u, 1440u},
        {2560u, 1600u}, {3840u, 2160u}
    };
    uint32_t i;
    for (i = 0u; i < sizeof(*fake) / sizeof(uint32_t); ++i) {
        ((uint32_t *)fake)[i] = 0u;
    }
    fake->regs[TEST_ID / 4u] = 0x4246444fu;
    fake->regs[TEST_VERSION / 4u] = 2u;
    fake->regs[TEST_CAPS / 4u] = caps;
    if ((caps & 8u) != 0u) {
        fake->regs[(TEST_SECOND_BASE + TEST_MAX_WIDTH) / 4u] = 4096u;
        fake->regs[(TEST_SECOND_BASE + TEST_MAX_HEIGHT) / 4u] = 2304u;
        fake->regs[(TEST_SECOND_BASE + TEST_FORMATS) / 4u] = 1u << 1;
        fake->regs[(TEST_SECOND_BASE + TEST_FB_BASE_LO) / 4u] = (uint32_t)TEST_S1_FB_BASE;
        fake->regs[(TEST_SECOND_BASE + TEST_FB_BASE_HI) / 4u] = (uint32_t)(TEST_S1_FB_BASE >> 32);
        fake->regs[(TEST_SECOND_BASE + TEST_FB_SIZE_REG) / 4u] = TEST_FB_SIZE;
    }
    fake->regs[TEST_MAX_WIDTH / 4u] = 4096u;
    fake->regs[TEST_MAX_HEIGHT / 4u] = 2304u;
    fake->regs[TEST_FORMATS / 4u] = 1u << 1;
    fake->regs[TEST_FB_BASE_LO / 4u] = (uint32_t)TEST_FB_BASE;
    fake->regs[TEST_FB_BASE_HI / 4u] = (uint32_t)(TEST_FB_BASE >> 32);
    fake->regs[TEST_FB_SIZE_REG / 4u] = TEST_FB_SIZE;
    fake->regs[TEST_DRIVER_PROTOCOLS / 4u] = 1u << 1;
    fake->regs[TEST_MODE_COUNT / 4u] = TEST_MODE_COUNT_VALUE;
    fake->regs[TEST_CURSOR_MAX_WIDTH / 4u] = 64u;
    fake->regs[TEST_CURSOR_MAX_HEIGHT / 4u] = 64u;
    fake->regs[TEST_CURSOR_FORMATS / 4u] = 1u << 2;
    for (i = 0u; i < TEST_MODE_COUNT_VALUE; ++i) {
        uint32_t entry = TEST_MODE_TABLE / 4u + i * 4u;
        fake->regs[entry] = modes[i][0];
        fake->regs[entry + 1u] = modes[i][1];
        fake->regs[entry + 2u] = 1u;
    }
}

static OD_IO test_io(TEST_DEVICE *fake, uint32_t physical_ok)
{
    OD_IO io;
    io.context = fake;
    io.read = test_read;
    io.write = test_write;
    io.barrier = test_barrier;
    io.frame = (volatile uint32_t *)&frame_storage[TEST_GUARD_WORDS];
    io.physical = physical_ok != 0u ? TEST_FB_BASE : TEST_FB_BASE + 0x1000u;
    io.size = TEST_FB_SIZE;
    return io;
}

static OD_IO test_second_io(TEST_DEVICE *fake)
{
    OD_IO io = test_io(fake, 1u);
    io.frame = second_frame_storage;
    io.physical = TEST_S1_FB_BASE;
    return io;
}

static int test_start_bar_and_mode_validation(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 7u);
    io = test_io(&fake, 0u);
    CHECK(OdStart(&device, &io) == 0);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(device.count == 14u);
    CHECK(device.active.width == 640u && device.active.height == 480u);
    CHECK(OdSetMode(&device, 1234u, 567u) != 0);
    CHECK(fake.regs[TEST_STRIDE / 4u] == 4936u);
    CHECK(OdSetMode(&device, 800u, 600u) != 0);
    CHECK(fake.regs[TEST_STRIDE / 4u] == 3200u);
    OdStop(&device);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 0u);
    return 0;
}

static int test_overflow_mode_table_is_rejected(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 3u);
    fake.regs[TEST_MAX_WIDTH / 4u] = 0xffffffffu;
    fake.regs[TEST_MAX_HEIGHT / 4u] = 0xffffffffu;
    fake.regs[TEST_MODE_COUNT / 4u] = 1u;
    fake.regs[TEST_MODE_TABLE / 4u] = 0x80000000u;
    fake.regs[TEST_MODE_TABLE / 4u + 1u] = 0x80000000u;
    fake.regs[TEST_MODE_TABLE / 4u + 2u] = 1u;
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) == 0);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 0u);
    return 0;
}

static int test_present_stride_x_and_guard_bytes(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    const uint32_t width = 640u;
    const uint32_t height = 480u;
    const uint32_t pitch = width * 4u + 8u;
    uint32_t i;
    for (i = 0u; i < TEST_GUARD_WORDS; ++i) {
        frame_storage[i] = TEST_SENTINEL;
        frame_storage[TEST_GUARD_WORDS + TEST_PIXEL_COUNT + i] = TEST_SENTINEL;
    }
    frame_storage[TEST_GUARD_WORDS + width * height] = TEST_SENTINEL;
    source_frame[0] = 0x11u;
    source_frame[1] = 0x22u;
    source_frame[2] = 0x33u;
    source_frame[3] = 0xeeu;
    source_frame[pitch + 4u] = 0x44u;
    source_frame[pitch + 5u] = 0x55u;
    source_frame[pitch + 6u] = 0x66u;
    source_frame[pitch + 7u] = 0xffu;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdPresent(&device, source_frame, pitch) != 0);
    CHECK(frame_storage[TEST_GUARD_WORDS] == 0x00332211u);
    CHECK(frame_storage[TEST_GUARD_WORDS + width + 1u] == 0x00665544u);
    CHECK(frame_storage[TEST_GUARD_WORDS + width * height] == TEST_SENTINEL);
    for (i = 0u; i < TEST_GUARD_WORDS; ++i) {
        CHECK(frame_storage[i] == TEST_SENTINEL);
        CHECK(frame_storage[TEST_GUARD_WORDS + TEST_PIXEL_COUNT + i] == TEST_SENTINEL);
    }
    CHECK(fake.generation == 1u);
    CHECK((fake.regs[TEST_STATUS / 4u] & TEST_STATUS_FRAME_SINCE_COMMIT) != 0u);
    return 0;
}

static void test_queue_event(TEST_DEVICE *fake, uint64_t sequence,
                             uint32_t width, uint32_t height)
{
    TEST_EVENT *event = &fake->queue[fake->queue_count++];
    event->sequence = sequence;
    event->type = TEST_EVENT_MODE_REQUEST;
    event->args[0] = width;
    event->args[1] = height;
    event->args[2] = 1u;
    event->args[3] = 0u;
}

static int test_poll_drains_stale_and_mode_requests(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdPresent(&device, source_frame, 640u * 4u) != 0);
    test_queue_event(&fake, 1u, 640u, 480u);
    test_queue_event(&fake, 2u, 800u, 600u);
    test_queue_event(&fake, 3u, 640u, 480u);
    fake.stale_next_response = 1u;
    CHECK(OdPoll(&device) != 0);
    CHECK(fake.queue_head == fake.queue_count);
    CHECK(fake.response_count == 1u);
    CHECK(fake.last_response_sequence == 3u);
    CHECK(device.pending_seq == 0u);
    CHECK(fake.last_response == TEST_REPLY_ACCEPT);
    CHECK((fake.regs[TEST_STATUS / 4u] & TEST_STATUS_ACTIVE) != 0u);
    CHECK(fake.regs[TEST_STRIDE / 4u] == 640u * 4u);
    CHECK((fake.regs[TEST_STATUS / 4u] & TEST_STATUS_FRAME_SINCE_COMMIT) != 0u);
    return 0;
}

static int test_current_mode_accept_retries_transient_failure(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    test_queue_event(&fake, 51u, 640u, 480u);
    fake.fail_next_response = 1u;
    CHECK(OdPoll(&device) == 0);
    CHECK(device.pending_seq == 51u);
    CHECK(fake.response_count == 0u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.pending_seq == 0u);
    CHECK(fake.response_count == 1u);
    CHECK(fake.response_sequences[0] == 51u);
    CHECK(fake.responses[0] == TEST_REPLY_ACCEPT);
    return 0;
}

static int test_poll_retries_queue_empty(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    test_queue_event(&fake, 1u, 640u, 480u);
    fake.queue_empty_on_next_pop = 1u;
    CHECK(OdPoll(&device) != 0);
    CHECK(fake.queue_head == fake.queue_count);
    CHECK(fake.response_count == 0u);
    return 0;
}

static int test_reset_recovery_does_not_publish_stale_frame(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    uint64_t before;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdPresent(&device, source_frame, 640u * 4u) != 0);
    CHECK(OdPresent(&device, source_frame, 640u * 4u) != 0);
    CHECK(fake.generation == 2u);
    CHECK(device.reset_pending == 0u);
    fake.regs[TEST_DRIVER_PROTOCOL / 4u] = 0u;
    fake.regs[TEST_STATUS / 4u] = 0u;
    fake.regs[TEST_ACTIVE_WIDTH / 4u] = 0u;
    fake.regs[TEST_ACTIVE_HEIGHT / 4u] = 0u;
    fake.regs[TEST_ACTIVE_FORMAT / 4u] = 0u;
    before = fake.generation;
    CHECK(OdPoll(&device) != 0);
    CHECK(fake.generation == before);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 1u);
    CHECK(fake.regs[TEST_ACTIVE_WIDTH / 4u] == 640u);
    CHECK((fake.regs[TEST_STATUS / 4u] & TEST_STATUS_ACTIVE) != 0u);
    CHECK((fake.regs[TEST_STATUS / 4u] & TEST_STATUS_FRAME_SINCE_COMMIT) == 0u);
    CHECK(device.reset_pending == 1u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.reset_pending == 1u);
    CHECK(fake.generation == before);
    CHECK(OdPresent(&device, source_frame, 640u * 4u) != 0);
    CHECK(fake.generation == before + 1u);
    CHECK(device.reset_pending == 1u);
    device.reset_pending = 0u; /* The miniport clears this after cache replay. */
    CHECK(device.reset_pending == 0u);
    return 0;
}

static int test_failed_reset_retry_keeps_previous_mode(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdSetMode(&device, 800u, 600u) != 0);
    fake.regs[TEST_DRIVER_PROTOCOL / 4u] = 0u;
    fake.regs[TEST_STATUS / 4u] = 0u;
    fake.regs[TEST_ACTIVE_WIDTH / 4u] = 0u;
    fake.regs[TEST_ACTIVE_HEIGHT / 4u] = 0u;
    fake.regs[TEST_ACTIVE_FORMAT / 4u] = 0u;
    fake.fail_commit = 1u;
    CHECK(OdPoll(&device) == 0);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 0u);
    CHECK(device.active_valid == 0u);
    CHECK(device.reset_pending == 0u);
    fake.fail_commit = 0u;
    CHECK(OdPoll(&device) != 0);
    CHECK(fake.regs[TEST_ACTIVE_WIDTH / 4u] == 800u);
    CHECK(fake.regs[TEST_ACTIVE_HEIGHT / 4u] == 600u);
    CHECK(fake.generation == 0u);
    CHECK(device.reset_pending == 1u);

    fake.regs[TEST_DRIVER_PROTOCOL / 4u] = 0u;
    fake.regs[TEST_STATUS / 4u] = 0u;
    fake.regs[TEST_ACTIVE_WIDTH / 4u] = 0u;
    fake.regs[TEST_ACTIVE_HEIGHT / 4u] = 0u;
    fake.regs[TEST_ACTIVE_FORMAT / 4u] = 0u;
    fake.fail_commit = 1u;
    CHECK(OdPoll(&device) == 0);
    CHECK(device.reset_pending == 1u);
    return 0;
}

static int test_pending_dynamic_mode_and_completion(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_IO io;
    test_device_init(&fake, 7u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    test_queue_event(&fake, 41u, 901u, 611u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.pending_seq == 41u);
    CHECK(device.pending_mode.width == 901u && device.pending_mode.height == 611u);
    CHECK(fake.response_count == 0u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.pending_seq == 41u);
    CHECK(fake.response_count == 0u);
    CHECK(OdCompleteModeRequest(&device, 41u, 0u) == 0);
    CHECK(OdSetMode(&device, 901u, 611u) != 0);
    CHECK(OdCompleteModeRequest(&device, 41u, 0u) != 0);
    CHECK(fake.last_response_sequence == 41u && fake.last_response == TEST_REPLY_ACCEPT);
    CHECK(device.pending_seq == 0u);
    test_queue_event(&fake, 42u, 1000u, 700u);
    test_queue_event(&fake, 43u, 1100u, 710u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.pending_seq == 43u);
    CHECK(OdCompleteModeRequest(&device, 42u, 2u) == 0);
    CHECK(OdCompleteModeRequest(&device, 43u, 3u) == 1);
    CHECK(fake.last_response == 0x302u);
    test_queue_event(&fake, 44u, 1200u, 720u);
    CHECK(OdPoll(&device) != 0);
    CHECK(device.pending_seq == 44u);
    CHECK(OdCompleteModeRequest(&device, 44u, 1u) == 1);
    CHECK(fake.last_response == 0x102u);
    return 0;
}

static int test_secondary_start_mode_disable_and_restore(void)
{
    TEST_DEVICE fake;
    OD_DEVICE primary = {0};
    OD_DEVICE second = {0};
    OD_IO primary_io;
    OD_IO second_io;
    test_device_init(&fake, 15u);
    primary_io = test_io(&fake, 1u);
    second_io = test_second_io(&fake);
    CHECK(OdStart(&primary, &primary_io) != 0);
    CHECK(OdStartSecondary(&second, &primary, &second_io) != 0);
    CHECK(second.started != 0u && second.disabled != 0u);
    CHECK(OdSetMode(&second, 640u, 480u) != 0);
    CHECK(OdPresent(&second, source_frame, 640u * 4u) != 0);
    CHECK(fake.second_generation == 1u);
    CHECK(fake.generation == 0u);
    CHECK(OdDisableSecondary(&second) != 0);
    CHECK((fake.regs[TEST_S1_STATUS / 4u] & TEST_S1_DISABLED) != 0u);
    fake.regs[TEST_S1_STATUS / 4u] = 0u; /* device reset while disabled */
    CHECK(OdRestoreSecondary(&second) != 0);
    CHECK((fake.regs[TEST_S1_STATUS / 4u] & TEST_S1_DISABLED) != 0u);
    CHECK(fake.second_generation == 1u);
    CHECK(OdSetMode(&second, 640u, 480u) != 0);
    fake.regs[TEST_S1_STATUS / 4u] = 0u; /* device reset while active */
    CHECK(OdRestoreSecondary(&second) != 0);
    CHECK(fake.regs[TEST_S1_ACTIVE_WIDTH / 4u] == 640u);
    CHECK(fake.second_generation == 1u);
    second_io.physical = TEST_FB_BASE;
    CHECK(OdStartSecondary(&second, &primary, &second_io) == 0);
    second_io.physical = TEST_S1_FB_BASE;
    second_io.frame = primary_io.frame + 1u;
    CHECK(OdStartSecondary(&second, &primary, &second_io) == 0);
    second_io.frame = second_frame_storage;
    OdStop(&second);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 1u);
    OdStop(&primary);
    return 0;
}

static int test_cursor_shape_position_and_capability(void)
{
    TEST_DEVICE fake;
    OD_DEVICE device = {0};
    OD_DEVICE restarted = {0};
    OD_IO io;
    const uint8_t cursor[24] = {
        1u, 2u, 3u, 4u, 5u, 6u, 7u, 8u, 0xeeu, 0xeeu, 0xeeu, 0xeeu,
        9u, 10u, 11u, 12u, 13u, 14u, 15u, 16u, 0xeeu, 0xeeu, 0xeeu, 0xeeu
    };
    test_device_init(&fake, 7u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdCursorShape(&device, cursor, 2u, 2u, 12u, 1u, 1u) != 0);
    CHECK(fake.cursor_words[0] == 0x04030201u);
    CHECK(fake.cursor_words[1] == 0x08070605u);
    CHECK(fake.cursor_words[2] == 0x0c0b0a09u);
    CHECK(fake.cursor_words[3] == 0x100f0e0du);
    CHECK(fake.regs[TEST_CURSOR_HOTSPOT / 4u] == 0x00010001u);
    CHECK(OdCursorPosition(&device, 10, 20, 1) != 0);
    CHECK(fake.regs[TEST_CURSOR_POSITION / 4u] == 0x0014000au);
    CHECK(fake.regs[TEST_CURSOR_ENABLE / 4u] == 1u);
    CHECK(OdCursorPosition(&device, 640, 20, 1) == 0);
    frame_storage[TEST_GUARD_WORDS] = TEST_SENTINEL;
    frame_storage[TEST_GUARD_WORDS + 640u * 480u - 1u] = TEST_SENTINEL;
    frame_storage[TEST_GUARD_WORDS + 640u * 480u] = TEST_SENTINEL;
    CHECK(OdStart(&restarted, &io) != 0);
    CHECK(fake.regs[TEST_CURSOR_ENABLE / 4u] == 0u);
    CHECK(OdBlank(&restarted) != 0);
    CHECK(fake.generation == 1u);
    CHECK(frame_storage[TEST_GUARD_WORDS] == 0u);
    CHECK(frame_storage[TEST_GUARD_WORDS + 640u * 480u - 1u] == 0u);
    CHECK(frame_storage[TEST_GUARD_WORDS + 640u * 480u] == TEST_SENTINEL);
    CHECK(OdCursorPosition(&device, 0, 0, 0) != 0);
    CHECK(fake.regs[TEST_CURSOR_ENABLE / 4u] == 0u);
    restarted.active_valid = 0u;
    CHECK(OdBlank(&restarted) == 0);
    CHECK(fake.generation == 1u);
    OdStop(&restarted);
    CHECK(OdBlank(&restarted) == 0);
    CHECK(fake.generation == 1u);

    test_device_init(&fake, 3u);
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) != 0);
    CHECK(OdCursorShape(&device, cursor, 2u, 2u, 12u, 0u, 0u) == 0);
    CHECK(OdCursorPosition(&device, 0, 0, 1) == 0);

    test_device_init(&fake, 7u);
    fake.regs[TEST_CURSOR_ENABLE / 4u] = 1u;
    fake.cursor_disable_fail = 1u;
    io = test_io(&fake, 1u);
    CHECK(OdStart(&device, &io) == 0);
    CHECK(fake.regs[TEST_DRIVER_PROTOCOL / 4u] == 0u);
    return 0;
}

int main(void)
{
    int result;
    result = test_start_bar_and_mode_validation();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_overflow_mode_table_is_rejected();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_present_stride_x_and_guard_bytes();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_poll_drains_stale_and_mode_requests();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_current_mode_accept_retries_transient_failure();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_poll_retries_queue_empty();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_reset_recovery_does_not_publish_stale_frame();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_failed_reset_retry_keeps_previous_mode();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_pending_dynamic_mode_and_completion();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_secondary_start_mode_disable_and_restore();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    result = test_cursor_shape_position_and_capability();
    if (result != 0) { fprintf(stderr, "odfb_test failed at line %d\n", result); return 1; }
    return 0;
}
