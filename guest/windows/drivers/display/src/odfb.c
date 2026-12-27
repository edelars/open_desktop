#include "odfb.h"

#define OD_ID 0x000u
#define OD_VERSION 0x004u
#define OD_CAPS 0x008u
#define OD_MAX_WIDTH 0x00cu
#define OD_MAX_HEIGHT 0x010u
#define OD_FORMATS 0x014u
#define OD_FB_BASE_LO 0x018u
#define OD_FB_BASE_HI 0x01cu
#define OD_FB_SIZE 0x020u
#define OD_WIDTH 0x040u
#define OD_HEIGHT 0x044u
#define OD_FORMAT 0x048u
#define OD_MODE_COMMIT 0x04cu
#define OD_ACTIVE_WIDTH 0x060u
#define OD_ACTIVE_HEIGHT 0x064u
#define OD_ACTIVE_FORMAT 0x068u
#define OD_STRIDE 0x06cu
#define OD_STATUS 0x070u
#define OD_FRAME_GENERATION 0x080u

#define OD_DRIVER_PROTOCOLS 0x100u
#define OD_DRIVER_PROTOCOL 0x104u
#define OD_EVENT_STATUS 0x108u
#define OD_MODE_COUNT 0x110u
#define OD_EVENT_PENDING 0x140u
#define OD_EVENT_CAPACITY 0x144u
#define OD_EVENT_POP 0x148u
#define OD_EVENT_SEQ_LO 0x150u
#define OD_EVENT_SEQ_HI 0x154u
#define OD_EVENT_TYPE 0x158u
#define OD_EVENT_ARG0 0x160u
#define OD_EVENT_ARG1 0x164u
#define OD_EVENT_ARG2 0x168u
#define OD_EVENT_ARG3 0x16cu
#define OD_RESPONSE_SEQ_LO 0x180u
#define OD_RESPONSE_SEQ_HI 0x184u
#define OD_REQUEST_RESPONSE 0x188u
#define OD_MODE_TABLE 0x400u

#define OD_CURSOR_MAX_WIDTH 0x200u
#define OD_CURSOR_MAX_HEIGHT 0x204u
#define OD_CURSOR_FORMATS 0x208u
#define OD_CURSOR_STATUS 0x20cu
#define OD_CURSOR_WIDTH 0x210u
#define OD_CURSOR_HEIGHT 0x214u
#define OD_CURSOR_FORMAT 0x218u
#define OD_CURSOR_HOTSPOT 0x21cu
#define OD_CURSOR_IMAGE_INDEX 0x220u
#define OD_CURSOR_IMAGE_DATA 0x224u
#define OD_CURSOR_IMAGE_COMMIT 0x228u
#define OD_CURSOR_POSITION 0x230u
#define OD_CURSOR_ENABLE 0x234u

#define OD_EXPECTED_ID 0x4246444fu
#define OD_MIN_VERSION 2u
#define OD_CAP_MODE_LIST (1u << 0)
#define OD_CAP_EVENTS (1u << 1)
#define OD_CAP_CURSOR (1u << 2)
#define OD_CAP_SECOND_SCREEN (1u << 3)
#define OD_SECOND_BASE 0x300u
#define OD_S1_MAX_WIDTH (OD_SECOND_BASE + OD_MAX_WIDTH)
#define OD_S1_MAX_HEIGHT (OD_SECOND_BASE + OD_MAX_HEIGHT)
#define OD_S1_FORMATS (OD_SECOND_BASE + OD_FORMATS)
#define OD_S1_FB_BASE_LO (OD_SECOND_BASE + OD_FB_BASE_LO)
#define OD_S1_FB_BASE_HI (OD_SECOND_BASE + OD_FB_BASE_HI)
#define OD_S1_FB_SIZE (OD_SECOND_BASE + OD_FB_SIZE)
#define OD_S1_MODE_COMMIT 2u
#define OD_PROTOCOL_V1 1u
#define OD_FORMAT_BGRX8888 1u
#define OD_CURSOR_FORMAT_BGRA8888_PREMUL 2u
#define OD_FB_EXPECTED_SIZE 0x02400000u
#define OD_COMMIT_ERROR_MASK 0x0000ff00u
#define OD_FRAME_ERROR_MASK 0x00ff0000u
#define OD_PROTOCOL_ERROR_MASK 0x00ff0000u
#define OD_POP_ERROR_MASK 0x000000ffu
#define OD_RESPONSE_ERROR_MASK 0x0000ff00u
#define OD_CURSOR_DATA_ERROR_MASK 0x000000ffu
#define OD_CURSOR_IMAGE_ERROR_MASK 0x0000ff00u
#define OD_CURSOR_POSITION_ERROR_MASK 0x00ff0000u
#define OD_CURSOR_ENABLE_ERROR_MASK 0xff000000u
#define OD_MODE_REQUEST 1u
#define OD_RESPONSE_ACCEPT 0x00000001u
#define OD_RESPONSE_REJECT_UNSUPPORTED 0x00000102u
#define OD_POP_NOT_ENABLED 0x07u
#define OD_POP_QUEUE_EMPTY 0x08u
#define OD_RESPONSE_STALE_REQUEST 0x09u

static uint32_t od_read(OD_DEVICE *device, uint32_t offset)
{
    return device->io.read(device->io.context, device->register_base + offset);
}

static void od_write(OD_DEVICE *device, uint32_t offset, uint32_t value)
{
    device->io.write(device->io.context, device->register_base + offset, value);
}

static void od_barrier(OD_DEVICE *device)
{
    device->io.barrier(device->io.context);
}

static int od_mode_index(const OD_DEVICE *device, uint32_t width, uint32_t height,
                         uint32_t *index)
{
    uint32_t i;
    for (i = 0; i < device->count; ++i) {
        if (device->modes[i].width == width && device->modes[i].height == height) {
            if (index != NULL) {
                *index = i;
            }
            return 1;
        }
    }
    return 0;
}

static int od_mode_fits(uint32_t width, uint32_t height, uint32_t max_width,
                        uint32_t max_height, uint32_t frame_size)
{
    uint64_t row_bytes;
    if (width == 0u || height == 0u || width > max_width || height > max_height) {
        return 0;
    }
    row_bytes = (uint64_t)width * 4u;
    if (row_bytes > (uint64_t)frame_size) {
        return 0;
    }
    return (uint64_t)height <= (uint64_t)frame_size / row_bytes;
}

static int od_active_mode_matches(OD_DEVICE *device, uint32_t width, uint32_t height)
{
    uint32_t status = od_read(device, OD_STATUS);
    return (status & 1u) != 0u && od_read(device, OD_ACTIVE_WIDTH) == width &&
           od_read(device, OD_ACTIVE_HEIGHT) == height &&
           od_read(device, OD_ACTIVE_FORMAT) == OD_FORMAT_BGRX8888 &&
           od_read(device, OD_STRIDE) == width * 4u;
}

static int od_commit_mode(OD_DEVICE *device, uint32_t width, uint32_t height)
{
    uint32_t status;
    if (!od_mode_fits(width, height, device->max_width, device->max_height,
                      device->frame_size) ||
        (device->formats & (1u << OD_FORMAT_BGRX8888)) == 0u) {
        return 0;
    }
    od_write(device, OD_WIDTH, width);
    od_write(device, OD_HEIGHT, height);
    od_write(device, OD_FORMAT, OD_FORMAT_BGRX8888);
    od_barrier(device);
    od_write(device, OD_MODE_COMMIT, 1u);
    od_barrier(device);
    status = od_read(device, OD_STATUS);
    if ((status & OD_COMMIT_ERROR_MASK) != 0u || (status & 1u) == 0u ||
        (status & 2u) != 0u ||
        !od_active_mode_matches(device, width, height)) {
        return 0;
    }
    device->active.width = width;
    device->active.height = height;
    device->active_valid = 1u;
    device->disabled = 0u;
    return 1;
}

static int od_ring_frame(OD_DEVICE *device)
{
    uint32_t status;
    od_barrier(device);
    od_write(device, OD_FRAME_GENERATION, 0u);
    od_barrier(device);
    status = od_read(device, OD_STATUS);
    return (status & 1u) != 0u && (status & 2u) != 0u &&
           (status & OD_FRAME_ERROR_MASK) == 0u;
}

static int od_enable_protocol(OD_DEVICE *device)
{
    uint32_t status;
    od_write(device, OD_DRIVER_PROTOCOL, 0u);
    od_barrier(device);
    od_write(device, OD_DRIVER_PROTOCOL, OD_PROTOCOL_V1);
    od_barrier(device);
    status = od_read(device, OD_EVENT_STATUS);
    if ((status & OD_PROTOCOL_ERROR_MASK) != 0u ||
        od_read(device, OD_DRIVER_PROTOCOL) != OD_PROTOCOL_V1) {
        od_write(device, OD_DRIVER_PROTOCOL, 0u);
        od_barrier(device);
        return 0;
    }
    return 1;
}

int OdStart(OD_DEVICE *device, const OD_IO *io)
{
    OD_DEVICE candidate = {0};
    uint32_t version;
    uint32_t count;
    uint32_t i;
    uint32_t previous_width = 0u;
    uint32_t previous_height = 0u;
    uint64_t fb_base;
    uint32_t active_status;
    int active_in_list = 0;

    if (device == NULL || io == NULL || io->read == NULL || io->write == NULL ||
        io->barrier == NULL || io->frame == NULL) {
        return 0;
    }
    candidate.io = *io;
    if (io->read(io->context, OD_ID) != OD_EXPECTED_ID) {
        return 0;
    }
    version = io->read(io->context, OD_VERSION);
    candidate.caps = io->read(io->context, OD_CAPS);
    if (version < OD_MIN_VERSION ||
        (candidate.caps & (OD_CAP_MODE_LIST | OD_CAP_EVENTS)) !=
            (OD_CAP_MODE_LIST | OD_CAP_EVENTS) ||
        (io->read(io->context, OD_DRIVER_PROTOCOLS) & (1u << OD_PROTOCOL_V1)) == 0u) {
        return 0;
    }
    candidate.max_width = io->read(io->context, OD_MAX_WIDTH);
    candidate.max_height = io->read(io->context, OD_MAX_HEIGHT);
    candidate.formats = io->read(io->context, OD_FORMATS);
    fb_base = ((uint64_t)io->read(io->context, OD_FB_BASE_HI) << 32) |
              (uint64_t)io->read(io->context, OD_FB_BASE_LO);
    candidate.frame_size = io->read(io->context, OD_FB_SIZE);
    if (candidate.max_width == 0u || candidate.max_height == 0u ||
        candidate.frame_size != OD_FB_EXPECTED_SIZE || io->physical != fb_base ||
        io->size < candidate.frame_size ||
        (candidate.formats & (1u << OD_FORMAT_BGRX8888)) == 0u) {
        return 0;
    }

    count = io->read(io->context, OD_MODE_COUNT);
    if (count == 0u || count > OD_MODE_LIMIT) {
        return 0;
    }
    for (i = 0u; i < count; ++i) {
        uint32_t entry = OD_MODE_TABLE + i * 16u;
        uint32_t width = io->read(io->context, entry);
        uint32_t height = io->read(io->context, entry + 4u);
        uint32_t format = io->read(io->context, entry + 8u);
        if (io->read(io->context, entry + 12u) != 0u || width == 0u ||
            !od_mode_fits(width, height, candidate.max_width,
                          candidate.max_height, candidate.frame_size) ||
            format >= 32u || (candidate.formats & (1u << format)) == 0u ||
            format != OD_FORMAT_BGRX8888) {
            return 0;
        }
        if (i != 0u &&
            (width < previous_width ||
             (width == previous_width && height <= previous_height))) {
            return 0;
        }
        candidate.modes[i].width = width;
        candidate.modes[i].height = height;
        previous_width = width;
        previous_height = height;
    }
    candidate.count = count;

    if ((candidate.caps & OD_CAP_CURSOR) != 0u) {
        candidate.cursor_max_width = io->read(io->context, OD_CURSOR_MAX_WIDTH);
        candidate.cursor_max_height = io->read(io->context, OD_CURSOR_MAX_HEIGHT);
        candidate.cursor_formats = io->read(io->context, OD_CURSOR_FORMATS);
        if (candidate.cursor_max_width == 0u || candidate.cursor_max_height == 0u ||
            candidate.cursor_max_width > 64u || candidate.cursor_max_height > 64u ||
            (candidate.cursor_formats & (1u << OD_CURSOR_FORMAT_BGRA8888_PREMUL)) == 0u) {
            return 0;
        }
    }

    if (!od_enable_protocol(&candidate)) {
        od_write(&candidate, OD_DRIVER_PROTOCOL, 0u);
        od_barrier(&candidate);
        return 0;
    }
    if ((candidate.caps & OD_CAP_CURSOR) != 0u) {
        od_write(&candidate, OD_CURSOR_ENABLE, 0u);
        od_barrier(&candidate);
        if ((od_read(&candidate, OD_CURSOR_STATUS) & OD_CURSOR_ENABLE_ERROR_MASK) != 0u) {
            od_write(&candidate, OD_DRIVER_PROTOCOL, 0u);
            od_barrier(&candidate);
            return 0;
        }
    }
    active_status = od_read(&candidate, OD_STATUS);
    if ((active_status & 1u) != 0u) {
        uint32_t width = od_read(&candidate, OD_ACTIVE_WIDTH);
        uint32_t height = od_read(&candidate, OD_ACTIVE_HEIGHT);
        active_in_list = od_active_mode_matches(&candidate, width, height) &&
                         od_mode_index(&candidate, width, height, NULL);
        if (active_in_list) {
            candidate.active.width = width;
            candidate.active.height = height;
            candidate.active_valid = 1u;
        }
    }
    candidate.started = 1u;
    if (!active_in_list &&
        !od_commit_mode(&candidate, candidate.modes[0].width,
                        candidate.modes[0].height)) {
        od_write(&candidate, OD_DRIVER_PROTOCOL, 0u);
        od_barrier(&candidate);
        return 0;
    }
    *device = candidate;
    return 1;
}

int OdStartSecondary(OD_DEVICE *second, const OD_DEVICE *primary, const OD_IO *io)
{
    OD_DEVICE candidate = {0};
    uint64_t base;
    uint64_t primary_end;
    uint64_t second_end;
    uint64_t expected_base;
    uintptr_t primary_frame;
    uintptr_t second_frame;
    if (second == NULL || second == primary || primary == NULL ||
        primary->started == 0u || primary->secondary != 0u || io == NULL ||
        io->read == NULL ||
        io->write == NULL || io->barrier == NULL || io->frame == NULL ||
        (primary->caps & OD_CAP_SECOND_SCREEN) == 0u) {
        return 0;
    }
    candidate.io = *io;
    candidate.register_base = OD_SECOND_BASE;
    candidate.secondary = 1u;
    candidate.caps = primary->caps & ~OD_CAP_CURSOR;
    candidate.count = primary->count;
    candidate.max_width = io->read(io->context, OD_S1_MAX_WIDTH);
    candidate.max_height = io->read(io->context, OD_S1_MAX_HEIGHT);
    candidate.formats = io->read(io->context, OD_S1_FORMATS);
    base = ((uint64_t)io->read(io->context, OD_S1_FB_BASE_HI) << 32) |
           io->read(io->context, OD_S1_FB_BASE_LO);
    candidate.frame_size = io->read(io->context, OD_S1_FB_SIZE);
    expected_base = ((uint64_t)primary->io.read(primary->io.context, OD_S1_FB_BASE_HI) << 32) |
                    primary->io.read(primary->io.context, OD_S1_FB_BASE_LO);
    if (candidate.max_width != primary->max_width ||
        candidate.max_height != primary->max_height ||
        candidate.formats != primary->formats ||
        candidate.frame_size != primary->frame_size ||
        candidate.frame_size != OD_FB_EXPECTED_SIZE || base != expected_base ||
        io->physical != base || io->size < candidate.frame_size ||
        ((uintptr_t)io->frame & (sizeof(uint32_t) - 1u)) != 0u ||
        ((uintptr_t)primary->io.frame & (sizeof(uint32_t) - 1u)) != 0u ||
        io->frame == primary->io.frame ||
        base > UINT64_MAX - candidate.frame_size ||
        primary->io.physical > UINT64_MAX - primary->frame_size) {
        return 0;
    }
    primary_end = primary->io.physical + primary->frame_size;
    second_end = io->physical + candidate.frame_size;
    if (io->physical < primary_end && primary->io.physical < second_end) {
        return 0;
    }
    primary_frame = (uintptr_t)primary->io.frame;
    second_frame = (uintptr_t)io->frame;
    if (primary_frame > UINTPTR_MAX - primary->frame_size ||
        second_frame > UINTPTR_MAX - candidate.frame_size ||
        (second_frame < primary_frame + primary->frame_size &&
         primary_frame < second_frame + candidate.frame_size)) {
        return 0;
    }
    for (uint32_t i = 0u; i < candidate.count; ++i) {
        candidate.modes[i] = primary->modes[i];
    }
    candidate.started = 1u;
    *second = candidate;
    if (!OdDisableSecondary(second)) {
        *second = (OD_DEVICE){0};
        return 0;
    }
    return 1;
}

int OdDisableSecondary(OD_DEVICE *second)
{
    uint32_t status;
    if (second == NULL || second->started == 0u || second->secondary == 0u) {
        return 0;
    }
    od_write(second, OD_MODE_COMMIT, OD_S1_MODE_COMMIT);
    od_barrier(second);
    status = od_read(second, OD_STATUS);
    if ((status & OD_COMMIT_ERROR_MASK) != 0u || (status & 1u) != 0u ||
        (status & 4u) == 0u) {
        return 0;
    }
    second->active_valid = 0u;
    second->disabled = 1u;
    second->pending_seq = 0u;
    second->pending_mode = (OD_MODE){0};
    return 1;
}

int OdRestoreSecondary(OD_DEVICE *second)
{
    if (second == NULL || second->started == 0u || second->secondary == 0u) {
        return 0;
    }
    if (second->disabled != 0u) {
        return OdDisableSecondary(second);
    }
    if (second->active_valid == 0u) {
        return 0;
    }
    return od_commit_mode(second, second->active.width, second->active.height);
}

void OdStop(OD_DEVICE *device)
{
    if (device == NULL || device->started == 0u) {
        return;
    }
    if (device->secondary == 0u && (device->caps & OD_CAP_CURSOR) != 0u) {
        od_write(device, OD_CURSOR_ENABLE, 0u);
        od_barrier(device);
    }
    if (device->secondary == 0u) {
        od_write(device, OD_DRIVER_PROTOCOL, 0u);
        od_barrier(device);
    } else if (device->disabled == 0u) {
        (void)OdDisableSecondary(device);
    }
    device->pending_seq = 0u;
    device->pending_mode = (OD_MODE){0};
    device->started = 0u;
    device->cursor_visible = 0u;
}

int OdSetMode(OD_DEVICE *device, uint32_t width, uint32_t height)
{
    if (device == NULL || device->started == 0u) {
        return 0;
    }
    return od_commit_mode(device, width, height);
}

int OdPresent(OD_DEVICE *device, const void *pixels, uint32_t pitch)
{
    const uint8_t *source = (const uint8_t *)pixels;
    uint32_t row_bytes;
    uint32_t y;
    if (device == NULL || device->started == 0u || device->active_valid == 0u ||
        pixels == NULL || pitch == 0u) {
        return 0;
    }
    row_bytes = device->active.width * 4u;
    if (pitch < row_bytes ||
        (size_t)pitch > ((size_t)-1) / (size_t)device->active.height) {
        return 0;
    }
    for (y = 0u; y < device->active.height; ++y) {
        uint32_t x;
        const uint8_t *src = source + (size_t)y * pitch;
        volatile uint32_t *dst = device->io.frame +
                                 (size_t)y * device->active.width;
        for (x = 0u; x < device->active.width; ++x) {
            uint32_t pixel = (uint32_t)src[x * 4u] |
                             ((uint32_t)src[x * 4u + 1u] << 8) |
                             ((uint32_t)src[x * 4u + 2u] << 16);
            dst[x] = pixel;
        }
    }
    return od_ring_frame(device);
}

int OdBlank(OD_DEVICE *device)
{
    uint32_t y;
    if (device == NULL || device->started == 0u || device->active_valid == 0u) {
        return 0;
    }
    for (y = 0u; y < device->active.height; ++y) {
        uint32_t x;
        volatile uint32_t *row = device->io.frame +
                                 (size_t)y * device->active.width;
        for (x = 0u; x < device->active.width; ++x) {
            row[x] = 0u;
        }
    }
    return od_ring_frame(device);
}

static int od_restore_after_reset(OD_DEVICE *device)
{
    uint32_t width;
    uint32_t height;
    device->pending_seq = 0u;
    device->pending_mode = (OD_MODE){0};
    device->cursor_image_valid = 0u;
    device->cursor_visible = 0u;
    if (!od_enable_protocol(device)) {
        device->active_valid = 0u;
        return 0;
    }
    if (od_mode_fits(device->active.width, device->active.height,
                     device->max_width, device->max_height, device->frame_size)) {
        width = device->active.width;
        height = device->active.height;
    } else {
        width = device->modes[0].width;
        height = device->modes[0].height;
    }
    if (!od_commit_mode(device, width, height)) {
        od_write(device, OD_DRIVER_PROTOCOL, 0u);
        od_barrier(device);
        device->active_valid = 0u;
        return 0;
    }
    device->reset_pending = 1u;
    return 1;
}

static int od_respond(OD_DEVICE *device, uint64_t sequence, uint32_t response)
{
    uint32_t status;
    od_write(device, OD_RESPONSE_SEQ_LO, (uint32_t)sequence);
    od_write(device, OD_RESPONSE_SEQ_HI, (uint32_t)(sequence >> 32));
    od_barrier(device);
    od_write(device, OD_REQUEST_RESPONSE, response);
    od_barrier(device);
    status = od_read(device, OD_EVENT_STATUS);
    status = (status & OD_RESPONSE_ERROR_MASK) >> 8;
    if (status == OD_RESPONSE_STALE_REQUEST) {
        return 2;
    }
    return status == 0u;
}

int OdPoll(OD_DEVICE *device)
{
    uint32_t protocol;
    uint32_t processed;
    uint32_t capacity;
    if (device == NULL || device->started == 0u || device->secondary != 0u) {
        return 0;
    }
    protocol = od_read(device, OD_DRIVER_PROTOCOL);
    if (protocol == 0u) {
        return od_restore_after_reset(device);
    }
    if (protocol != OD_PROTOCOL_V1) {
        return 0;
    }
    capacity = od_read(device, OD_EVENT_CAPACITY);
    if (capacity == 0u || capacity > OD_MODE_LIMIT) {
        return 0;
    }
    for (processed = 0u; processed < capacity; ++processed) {
        uint32_t pending = od_read(device, OD_EVENT_PENDING);
        uint32_t status;
        uint32_t type;
        if (pending == 0u) {
            if (device->pending_seq != 0u && device->active_valid != 0u &&
                device->active.width == device->pending_mode.width &&
                device->active.height == device->pending_mode.height) {
                int completion = OdCompleteModeRequest(device, device->pending_seq, 0u);
                if (completion == 0) {
                    return 0;
                }
            }
            return 1;
        }
        od_write(device, OD_EVENT_POP, 1u);
        od_barrier(device);
        status = od_read(device, OD_EVENT_STATUS);
        if ((status & OD_POP_ERROR_MASK) != 0u) {
            uint32_t pop_error = status & OD_POP_ERROR_MASK;
            if (pop_error == OD_POP_QUEUE_EMPTY) {
                continue;
            }
            if (pop_error == OD_POP_NOT_ENABLED &&
                od_read(device, OD_DRIVER_PROTOCOL) == 0u) {
                return od_restore_after_reset(device);
            }
            return 0;
        }
        type = od_read(device, OD_EVENT_TYPE);
        if (type == OD_MODE_REQUEST) {
            uint64_t sequence = (uint64_t)od_read(device, OD_EVENT_SEQ_LO) |
                                 ((uint64_t)od_read(device, OD_EVENT_SEQ_HI) << 32);
            uint32_t width = od_read(device, OD_EVENT_ARG0);
            uint32_t height = od_read(device, OD_EVENT_ARG1);
            uint32_t format = od_read(device, OD_EVENT_ARG2);
            uint32_t screen = od_read(device, OD_EVENT_ARG3);
            if (sequence == 0u) {
                return 0;
            }
            /* A newly observed request supersedes the previously deferred one. */
            device->pending_seq = 0u;
            device->pending_mode = (OD_MODE){0};
            if (screen != 0u || format != OD_FORMAT_BGRX8888 ||
                !od_mode_fits(width, height, device->max_width,
                              device->max_height, device->frame_size) ||
                (device->formats & (1u << format)) == 0u) {
                int reply = od_respond(device, sequence, OD_RESPONSE_REJECT_UNSUPPORTED);
                if (reply == 0) return 0;
                continue;
            }
            device->pending_seq = sequence;
            device->pending_mode.width = width;
            device->pending_mode.height = height;
            if (device->active_valid != 0u && device->active.width == width &&
                device->active.height == height &&
                od_active_mode_matches(device, width, height)) {
                int completion = OdCompleteModeRequest(device, sequence, 0u);
                if (completion == 0) return 0;
            }
        }
    }
    return 1;
}

int OdCompleteModeRequest(OD_DEVICE *device, uint64_t sequence, uint32_t reason)
{
    uint32_t response;
    int reply;
    if (device == NULL || device->started == 0u || device->secondary != 0u ||
        sequence == 0u || sequence != device->pending_seq ||
        (reason != 0u && reason != 1u && reason != 2u && reason != 3u)) {
        return 0;
    }
    if (reason == 0u &&
        (device->active_valid == 0u ||
         device->active.width != device->pending_mode.width ||
         device->active.height != device->pending_mode.height ||
         !od_active_mode_matches(device, device->pending_mode.width,
                                 device->pending_mode.height))) {
        return 0;
    }
    response = reason == 0u ? OD_RESPONSE_ACCEPT :
               (2u | (reason << 8));
    reply = od_respond(device, sequence, response);
    if (reply == 0) {
        return 0;
    }
    if (device->pending_seq == sequence) {
        device->pending_seq = 0u;
        device->pending_mode = (OD_MODE){0};
    }
    return reply;
}

int OdCursorShape(OD_DEVICE *device, const void *pixels, uint32_t width,
                  uint32_t height, uint32_t pitch, uint32_t hot_x,
                  uint32_t hot_y)
{
    const uint8_t *source = (const uint8_t *)pixels;
    uint32_t row_bytes;
    uint32_t y;
    uint32_t status;
    if (device == NULL || device->started == 0u || device->secondary != 0u ||
        (device->caps & OD_CAP_CURSOR) == 0u || pixels == NULL ||
        width == 0u || height == 0u || width > device->cursor_max_width ||
        height > device->cursor_max_height || hot_x >= width || hot_y >= height ||
        hot_x > 0xffffu || hot_y > 0xffffu) {
        return 0;
    }
    row_bytes = width * 4u;
    if (pitch < row_bytes ||
        (size_t)pitch > ((size_t)-1) / (size_t)height) {
        return 0;
    }
    od_write(device, OD_CURSOR_IMAGE_INDEX, 0u);
    for (y = 0u; y < height; ++y) {
        uint32_t x;
        const uint8_t *src = source + (size_t)y * pitch;
        for (x = 0u; x < width; ++x) {
            uint32_t pixel = (uint32_t)src[x * 4u] |
                             ((uint32_t)src[x * 4u + 1u] << 8) |
                             ((uint32_t)src[x * 4u + 2u] << 16) |
                             ((uint32_t)src[x * 4u + 3u] << 24);
            od_write(device, OD_CURSOR_IMAGE_DATA, pixel);
        }
    }
    od_barrier(device);
    status = od_read(device, OD_CURSOR_STATUS);
    if ((status & OD_CURSOR_DATA_ERROR_MASK) != 0u) {
        return 0;
    }
    od_write(device, OD_CURSOR_WIDTH, width);
    od_write(device, OD_CURSOR_HEIGHT, height);
    od_write(device, OD_CURSOR_FORMAT, OD_CURSOR_FORMAT_BGRA8888_PREMUL);
    od_write(device, OD_CURSOR_HOTSPOT, hot_x | (hot_y << 16));
    od_barrier(device);
    od_write(device, OD_CURSOR_IMAGE_COMMIT, 1u);
    od_barrier(device);
    status = od_read(device, OD_CURSOR_STATUS);
    if ((status & OD_CURSOR_IMAGE_ERROR_MASK) != 0u) {
        return 0;
    }
    device->cursor_image_valid = 1u;
    return 1;
}

int OdCursorPosition(OD_DEVICE *device, int32_t x, int32_t y, int visible)
{
    uint32_t status;
    if (device == NULL || device->started == 0u || device->secondary != 0u ||
        (device->caps & OD_CAP_CURSOR) == 0u) {
        return 0;
    }
    if (!visible) {
        od_write(device, OD_CURSOR_ENABLE, 0u);
        od_barrier(device);
        status = od_read(device, OD_CURSOR_STATUS);
        if ((status & OD_CURSOR_ENABLE_ERROR_MASK) != 0u) {
            return 0;
        }
        device->cursor_visible = 0u;
        return 1;
    }
    if (device->cursor_image_valid == 0u || device->active_valid == 0u ||
        x < 0 || y < 0 || (uint32_t)x >= device->active.width ||
        (uint32_t)y >= device->active.height) {
        return 0;
    }
    od_write(device, OD_CURSOR_POSITION, (uint32_t)x | ((uint32_t)y << 16));
    od_barrier(device);
    status = od_read(device, OD_CURSOR_STATUS);
    if ((status & OD_CURSOR_POSITION_ERROR_MASK) != 0u) {
        return 0;
    }
    od_write(device, OD_CURSOR_ENABLE, 1u);
    od_barrier(device);
    status = od_read(device, OD_CURSOR_STATUS);
    if ((status & OD_CURSOR_ENABLE_ERROR_MASK) != 0u) {
        return 0;
    }
    device->cursor_visible = 1u;
    return 1;
}
