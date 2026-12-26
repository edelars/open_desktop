#include <stdint.h>

#include "../drivers/display/src/od3d11.h"
#include "../drivers/display/src/odgx.h"
#include "od3d11_ddi_test.h"

#define OD_GUEST_BASE UINT64_C(0x00100000)
#define OD_GUEST_VERTICES UINT64_C(0x00020000)
#define OD_GUEST_VERTEX_SHADER UINT64_C(0x00021000)
#define OD_GUEST_PIXEL_SHADER UINT64_C(0x00022000)
#define OD_GUEST_STAGING UINT64_C(0x00280000)
#define OD_GUEST_SCRATCH UINT64_C(0x00300000)
#define OD_GUEST_SCRATCH_END UINT64_C(0x00500000)
#define OD_GUEST_DISPLAY UINT64_C(0xfc000000)
#define OD_GUEST_GRAPHICS UINT64_C(0xfc400000)
#define OD_GUEST_FRAMEBUFFER UINT64_C(0xf8000000)

#define OD_DISPLAY_WIDTH 0x040u
#define OD_DISPLAY_HEIGHT 0x044u
#define OD_DISPLAY_FORMAT 0x048u
#define OD_DISPLAY_MODE_COMMIT 0x04cu
#define OD_DISPLAY_ACTIVE_WIDTH 0x060u
#define OD_DISPLAY_ACTIVE_HEIGHT 0x064u
#define OD_DISPLAY_ACTIVE_FORMAT 0x068u
#define OD_DISPLAY_STRIDE 0x06cu
#define OD_DISPLAY_STATUS 0x070u
#define OD_DISPLAY_GENERATION 0x080u
#define OD_DISPLAY_GENERATION_HI 0x084u

#define OD_GX_STATE 0x08u
#define OD_GX_EPOCH 0x0cu
#define OD_GX_SLOT 0x20u
#define OD_GX_STATE_READY 1u
#define OD_GX_SLOT_EMPTY 0u

#define OD_WIDTH 800u
#define OD_HEIGHT 600u
#define OD_STRIDE (OD_WIDTH * 4u)
#define OD_FRAME_BYTES (OD_STRIDE * OD_HEIGHT)
#define OD_OWNER UINT64_C(0x4f44475847535431)

typedef struct {
    ODGX_CONTEXT *kmd;
    uint64_t owner;
    uint64_t ticks;
    uint32_t expected_epoch;
    uint64_t expected_generation;
    uint32_t publications;
    uint32_t error;
} OD_GUEST_CONTEXT;

static ODGX_CONTEXT g_kmd;
static OD_GUEST_CONTEXT g_guest;

static uint32_t *od_mmio32(uint64_t base, uint32_t offset)
{
    return (uint32_t *)(uintptr_t)(base + offset);
}

static uint32_t od_read32(void *opaque, uint32_t offset)
{
    (void)opaque;
    return *(volatile uint32_t *)od_mmio32(OD_GUEST_GRAPHICS, offset);
}

static void od_write32(void *opaque, uint32_t offset, uint32_t value)
{
    (void)opaque;
    *(volatile uint32_t *)od_mmio32(OD_GUEST_GRAPHICS, offset) = value;
}

static void od_barrier(void *opaque)
{
    (void)opaque;
    __asm__ volatile("mfence" ::: "memory");
}

static void od_copy_words(uint32_t *destination, const uint32_t *source,
                          uint32_t words)
{
    __asm__ volatile("rep movsl"
                     : "+D"(destination), "+S"(source), "+c"(words)
                     :
                     : "memory");
}

static int od_stage_copy(void *opaque, uint64_t gpa, const void *source,
                         uint32_t bytes)
{
    uint32_t words;
    (void)opaque;
    if (gpa != OD_GUEST_STAGING || source == (const void *)0 || bytes == 0u ||
        bytes > ODGX_MAX_SHADER_BYTES || (bytes & 3u) != 0u ||
        gpa + bytes > OD_GUEST_SCRATCH) {
        return 0;
    }
    words = bytes / 4u;
    od_copy_words((uint32_t *)(uintptr_t)gpa, (const uint32_t *)source, words);
    return 1;
}

static uint64_t od_ticks(void *opaque)
{
    OD_GUEST_CONTEXT *context = (OD_GUEST_CONTEXT *)opaque;
    return context->ticks;
}

static void od_wait(void *opaque)
{
    OD_GUEST_CONTEXT *context = (OD_GUEST_CONTEXT *)opaque;
    ++context->ticks;
    __asm__ volatile("pause" ::: "memory");
}

static uint64_t od_display_generation(void)
{
    uint64_t high = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_GENERATION_HI);
    uint64_t low = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_GENERATION);
    return (high << 32) | low;
}

static int od_display_mode_is_ready(void)
{
    uint32_t status = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_STATUS);
    return (status & 1u) != 0u &&
           *(volatile uint32_t *)od_mmio32(
               OD_GUEST_DISPLAY, OD_DISPLAY_ACTIVE_WIDTH) == OD_WIDTH &&
           *(volatile uint32_t *)od_mmio32(
               OD_GUEST_DISPLAY, OD_DISPLAY_ACTIVE_HEIGHT) == OD_HEIGHT &&
           *(volatile uint32_t *)od_mmio32(
               OD_GUEST_DISPLAY, OD_DISPLAY_ACTIVE_FORMAT) == 1u &&
           *(volatile uint32_t *)od_mmio32(
               OD_GUEST_DISPLAY, OD_DISPLAY_STRIDE) == OD_STRIDE;
}

static void od_image_ready(void *opaque, const uint32_t *scratch,
                           uint32_t width, uint32_t height, uint32_t stride)
{
    OD_GUEST_CONTEXT *context = (OD_GUEST_CONTEXT *)opaque;
    uint32_t current_epoch;
    uint32_t current_slot;
    uint32_t copied_epoch;
    uint32_t copied_slot;
    uint32_t copied_state;
    uint64_t before;
    uint64_t copied_generation;
    uint64_t after;
    uint32_t *framebuffer;
    uint32_t status;

    current_epoch = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_GRAPHICS, OD_GX_EPOCH);
    current_slot = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_GRAPHICS, OD_GX_SLOT);
    before = od_display_generation();
    if (width != OD_WIDTH || height != OD_HEIGHT || stride != OD_STRIDE ||
        scratch != (const uint32_t *)(uintptr_t)OD_GUEST_SCRATCH ||
        OD_GUEST_SCRATCH + OD_FRAME_BYTES > OD_GUEST_SCRATCH_END ||
        current_epoch != context->expected_epoch ||
        current_slot != OD_GX_SLOT_EMPTY ||
        *(volatile uint32_t *)od_mmio32(
            OD_GUEST_GRAPHICS, OD_GX_STATE) != OD_GX_STATE_READY ||
        !od_display_mode_is_ready() || before != context->expected_generation ||
        before == UINT64_MAX) {
        context->error = 1u;
        return;
    }

    framebuffer = (uint32_t *)(uintptr_t)OD_GUEST_FRAMEBUFFER;
    od_copy_words(framebuffer, scratch, OD_WIDTH * OD_HEIGHT);
    __asm__ volatile("mfence" ::: "memory");

    copied_epoch = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_GRAPHICS, OD_GX_EPOCH);
    copied_state = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_GRAPHICS, OD_GX_STATE);
    copied_slot = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_GRAPHICS, OD_GX_SLOT);
    copied_generation = od_display_generation();
    if (copied_epoch != current_epoch || copied_epoch != context->expected_epoch ||
        copied_state != OD_GX_STATE_READY || copied_slot != OD_GX_SLOT_EMPTY) {
        context->error = 3u;
        return;
    }
    if (copied_generation != before || !od_display_mode_is_ready()) {
        context->error = 4u;
        return;
    }

    *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_GENERATION) = 1u;
    __asm__ volatile("mfence" ::: "memory");

    after = od_display_generation();
    status = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_STATUS);
    if (after != before + 1u || (status & 3u) != 3u ||
        ((status >> 16) & 0xffu) != 0u || !od_display_mode_is_ready()) {
        context->error = 2u;
        return;
    }
    context->expected_generation = after;
    ++context->publications;
}

static int od_dispatch(void *opaque, ODGX_REQUEST *request,
                       const void *payload)
{
    OD_GUEST_CONTEXT *context = (OD_GUEST_CONTEXT *)opaque;
    uint8_t kmd_payload[ODGX_MAX_SHADER_BYTES];
    uint32_t i;
    if (request == (ODGX_REQUEST *)0 || request->data_bytes > sizeof(kmd_payload) ||
        (request->data_bytes != 0u && payload == (const void *)0)) {
        if (request != (ODGX_REQUEST *)0) request->status = ODGX_LIMIT;
        return 0;
    }
    for (i = 0u; i < request->data_bytes; ++i) {
        kmd_payload[i] = ((const uint8_t *)payload)[i];
    }
    (void)OdGxExecute(context->kmd, context->owner, request,
                      request->data_bytes == 0u ? (const void *)0 : kmd_payload,
                      (uint32_t *)(uintptr_t)OD_GUEST_SCRATCH,
                      ODGX_MAX_IMAGE_WORDS);
    return request->status == ODGX_OK && context->error == 0u;
}

static uint32_t od_shader_bytes(uint64_t address)
{
    const volatile uint32_t *words = (const volatile uint32_t *)(uintptr_t)address;
    uint32_t dwords = words[1];
    if (dwords < 3u || dwords > ODGX_MAX_SHADER_BYTES / sizeof(uint32_t)) {
        return 0u;
    }
    return dwords * (uint32_t)sizeof(uint32_t);
}

static void od_halt(uint32_t status)
{
    __asm__ volatile("hlt" : : "a"(status) : "memory");
    for (;;) {
        __asm__ volatile("pause" ::: "memory");
    }
}

void __cdecl OdGuestEntry(void)
{
    ODGX_IO io = {0};
    OD3D11_DDI_TEST_RESULT result = {0u, 0u};
    const void *vertices = (const void *)(uintptr_t)OD_GUEST_VERTICES;
    const void *vertex_shader = (const void *)(uintptr_t)OD_GUEST_VERTEX_SHADER;
    const void *pixel_shader = (const void *)(uintptr_t)OD_GUEST_PIXEL_SHADER;
    uint32_t vertex_shader_bytes = od_shader_bytes(OD_GUEST_VERTEX_SHADER);
    uint32_t pixel_shader_bytes = od_shader_bytes(OD_GUEST_PIXEL_SHADER);
    uint32_t initial_epoch;
    uint32_t display_status;
    uint32_t failure_status;
    int ddi_status;

    if (vertex_shader_bytes == 0u || pixel_shader_bytes == 0u ||
        OD_GUEST_SCRATCH + OD_FRAME_BYTES > OD_GUEST_SCRATCH_END) {
        od_halt(0xd3110001u);
    }

    *(volatile uint32_t *)od_mmio32(OD_GUEST_DISPLAY, OD_DISPLAY_WIDTH) = OD_WIDTH;
    *(volatile uint32_t *)od_mmio32(OD_GUEST_DISPLAY, OD_DISPLAY_HEIGHT) = OD_HEIGHT;
    *(volatile uint32_t *)od_mmio32(OD_GUEST_DISPLAY, OD_DISPLAY_FORMAT) = 1u;
    __asm__ volatile("mfence" ::: "memory");
    *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_MODE_COMMIT) = 1u;
    __asm__ volatile("mfence" ::: "memory");
    display_status = *(volatile uint32_t *)od_mmio32(
        OD_GUEST_DISPLAY, OD_DISPLAY_STATUS);
    if (!od_display_mode_is_ready() || ((display_status >> 8) & 0xffu) != 0u) {
        od_halt(0xd3110002u);
    }

    initial_epoch = od_read32(&g_guest, OD_GX_EPOCH);
    g_guest.kmd = &g_kmd;
    g_guest.owner = OD_OWNER;
    g_guest.ticks = 0u;
    g_guest.expected_epoch = initial_epoch;
    g_guest.expected_generation = od_display_generation();
    g_guest.publications = 0u;
    g_guest.error = 0u;

    io.context = &g_guest;
    io.read32 = od_read32;
    io.write32 = od_write32;
    io.barrier = od_barrier;
    io.stage_copy = od_stage_copy;
    io.staging_gpa = OD_GUEST_STAGING;
    io.staging_bytes = ODGX_MAX_SHADER_BYTES;
    io.ticks = od_ticks;
    io.wait = od_wait;
    io.timeout_ticks = UINT64_C(100000);
    io.image_ready = od_image_ready;
    if (!OdGxInit(&g_kmd, &io, OD_OWNER)) {
        od_halt(0xd3110003u);
    }

    ddi_status = Od3D11DdiTestRun(
        od_dispatch, &g_guest, initial_epoch, vertices, 36u,
        vertex_shader, vertex_shader_bytes, pixel_shader,
        pixel_shader_bytes, &result);
    if (ddi_status != 0 || result.status != 0u || g_guest.error != 0u ||
        g_guest.publications != 2u || result.rejected_status != ODGX_UNSUPPORTED) {
        if (!OdGxStop(&g_kmd, OD_OWNER) && g_guest.error != 3u) {
            od_halt(0xd3110006u);
        }
        if (g_guest.error == 1u) {
            failure_status = 0xd3110009u;
        } else if (g_guest.error == 2u) {
            failure_status = 0xd311000au;
        } else if (g_guest.error == 3u) {
            failure_status = 0xd3110007u;
        } else if (g_guest.error == 4u) {
            failure_status = 0xd3110008u;
        } else if (ddi_status != 0) {
            failure_status = 0xd3110100u | ((uint32_t)(-ddi_status) & 0xffu);
        } else if (result.status != 0u) {
            failure_status = 0xd3110200u | (result.status & 0xffu);
        } else {
            failure_status = 0xd3110004u;
        }
        od_halt(failure_status);
    }
    if (!OdGxStop(&g_kmd, OD_OWNER)) {
        od_halt(0xd3110005u);
    }
    od_halt(0u);
}

void *memcpy(void *destination, const void *source, SIZE_T bytes)
{
    void *result = destination;
    uint8_t *out = (uint8_t *)destination;
    const uint8_t *in = (const uint8_t *)source;
    __asm__ volatile("cld\n\trep movsb"
                     : "+D"(out), "+S"(in), "+c"(bytes)
                     :
                     : "cc", "memory");
    return result;
}

void *memset(void *destination, int value, SIZE_T bytes)
{
    void *result = destination;
    uint8_t *out = (uint8_t *)destination;
    uint8_t fill = (uint8_t)value;
    __asm__ volatile("cld\n\trep stosb"
                     : "+D"(out), "+c"(bytes)
                     : "a"(fill)
                     : "cc", "memory");
    return result;
}
