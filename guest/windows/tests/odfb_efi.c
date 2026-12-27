#include "../drivers/display/src/odfb.h"

#include <emmintrin.h>
#include <intrin.h>
#include <stdint.h>

#define ODFB_REGISTER_BYTES 0x1000u
#define ODFB_FRAME_BYTES 0x02400000u
#define ODFB_EVENT_POP 0x148u
#define ODFB_POLL_ATTEMPTS 1000u
#define ODFB_STALL_MICROSECONDS 10000u

typedef uintptr_t (*OD_EFI_STALL)(void *context, uintptr_t microseconds);

typedef struct {
    volatile uint8_t *registers;
    uint32_t event_pops;
} OD_EFI_CONTEXT;

static uint32_t pixels[800u * 600u];

static uint32_t od_efi_read(void *opaque, uint32_t offset)
{
    OD_EFI_CONTEXT *context = (OD_EFI_CONTEXT *)opaque;
    if (context == 0 || offset > ODFB_REGISTER_BYTES - sizeof(uint32_t) ||
        (offset & 3u) != 0u) {
        return 0u;
    }
    return *(volatile uint32_t *)(context->registers + offset);
}

static void od_efi_write(void *opaque, uint32_t offset, uint32_t value)
{
    OD_EFI_CONTEXT *context = (OD_EFI_CONTEXT *)opaque;
    if (context == 0 || offset > ODFB_REGISTER_BYTES - sizeof(uint32_t) ||
        (offset & 3u) != 0u) {
        return;
    }
    *(volatile uint32_t *)(context->registers + offset) = value;
    if (offset == ODFB_EVENT_POP) {
        ++context->event_pops;
    }
}

static void od_efi_barrier(void *opaque)
{
    (void)opaque;
    _ReadWriteBarrier();
    _mm_mfence();
    _ReadWriteBarrier();
}

static void fill_pixels(uint32_t pixel, uint32_t count)
{
    uint32_t index;
    for (index = 0u; index < count; ++index) {
        pixels[index] = pixel;
    }
}

int odfb_efi_run(uint64_t bar0, uint64_t bar1, uint64_t bar2,
                 void *stall_context, OD_EFI_STALL stall)
{
    OD_EFI_CONTEXT context;
    OD_IO primary_io;
    OD_IO secondary_io;
    OD_DEVICE primary = {0};
    OD_DEVICE secondary = {0};
    uint32_t attempt;
    uint64_t sequence;

    if (bar0 != 0xfc000000u || bar1 != 0xf8000000u || bar2 != 0xf4000000u ||
        stall == 0) {
        return 0;
    }
    context.registers = (volatile uint8_t *)(uintptr_t)bar0;
    context.event_pops = 0u;

    primary_io.context = &context;
    primary_io.read = od_efi_read;
    primary_io.write = od_efi_write;
    primary_io.barrier = od_efi_barrier;
    primary_io.frame = (volatile uint32_t *)(uintptr_t)bar1;
    primary_io.physical = bar1;
    primary_io.size = ODFB_FRAME_BYTES;
    if (!OdStart(&primary, &primary_io) || !OdSetMode(&primary, 640u, 480u)) {
        return 0;
    }
    fill_pixels(0x00e04020u, 640u * 480u);
    if (!OdPresent(&primary, pixels, 640u * 4u)) {
        return 0;
    }

    secondary_io = primary_io;
    secondary_io.frame = (volatile uint32_t *)(uintptr_t)bar2;
    secondary_io.physical = bar2;
    if (!OdStartSecondary(&secondary, &primary, &secondary_io) ||
        !OdSetMode(&secondary, 640u, 480u)) {
        return 0;
    }
    fill_pixels(0x002040e0u, 640u * 480u);
    if (!OdPresent(&secondary, pixels, 640u * 4u) ||
        secondary.active.width != 640u || secondary.active.height != 480u) {
        return 0;
    }

    for (attempt = 0u; attempt < ODFB_POLL_ATTEMPTS; ++attempt) {
        uint32_t previous_pops = context.event_pops;
        if (!OdPoll(&primary)) {
            return 0;
        }
        if (primary.pending_seq != 0u) {
            if (context.event_pops != previous_pops + 1u) {
                return 0;
            }
            break;
        }
        if (context.event_pops != previous_pops ||
            stall(stall_context, ODFB_STALL_MICROSECONDS) != 0u) {
            return 0;
        }
    }
    if (attempt == ODFB_POLL_ATTEMPTS || primary.pending_seq == 0u ||
        primary.pending_mode.width != 800u || primary.pending_mode.height != 600u) {
        return 0;
    }
    sequence = primary.pending_seq;
    if (!OdSetMode(&primary, 800u, 600u) ||
        OdCompleteModeRequest(&primary, sequence, 0u) != OD_MODE_REQUEST_COMPLETED) {
        return 0;
    }
    fill_pixels(0x0020d020u, 800u * 600u);
    if (!OdPresent(&primary, pixels, 800u * 4u) ||
        primary.active.width != 800u || primary.active.height != 600u ||
        primary.io.frame[0] != 0x0020d020u ||
        secondary.active.width != 640u || secondary.active.height != 480u ||
        secondary.io.frame[0] != 0x002040e0u ||
        secondary.io.frame[640u * 480u - 1u] != 0x002040e0u) {
        return 0;
    }
    return 1;
}
