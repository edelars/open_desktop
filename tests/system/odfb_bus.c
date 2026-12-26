#include "../../guest/windows/drivers/display/src/odfb.h"

/* One serialized two-screen board per this integration test. */
static OD_DEVICE primary;
static OD_DEVICE secondary;

int odfb_start(void *context,
               uint32_t (*read_reg)(void *, uint32_t),
               void (*write_reg)(void *, uint32_t, uint32_t),
               void (*barrier)(void *), uint32_t *primary_frame,
               uint32_t *secondary_frame)
{
    OD_IO primary_io = {context, read_reg, write_reg, barrier, primary_frame,
                        0xf8000000ull, 0x02400000u};
    OD_IO secondary_io = {context, read_reg, write_reg, barrier, secondary_frame,
                          0xf4000000ull, 0x02400000u};
    if (!OdStart(&primary, &primary_io)) return 0;
    if (!OdStartSecondary(&secondary, &primary, &secondary_io)) {
        OdStop(&primary);
        return 0;
    }
    return (int)primary.count;
}

int odfb_start_single(void *context,
                      uint32_t (*read_reg)(void *, uint32_t),
                      void (*write_reg)(void *, uint32_t, uint32_t),
                      void (*barrier)(void *), uint32_t *frame)
{
    OD_IO io = {context, read_reg, write_reg, barrier, frame,
                0xf8000000ull, 0x02400000u};
    return OdStart(&primary, &io) ? (int)primary.count : 0;
}

int odfb_set_mode(uint32_t width, uint32_t height)
{
    return OdSetMode(&primary, width, height);
}

int odfb_set_second_mode(uint32_t width, uint32_t height)
{
    return OdSetMode(&secondary, width, height);
}

int odfb_poll(void) { return OdPoll(&primary); }
uint64_t odfb_pending_seq(void) { return primary.pending_seq; }
int odfb_complete(uint64_t seq, uint32_t reason)
{
    return OdCompleteModeRequest(&primary, seq, reason);
}
int odfb_disable_second(void) { return OdDisableSecondary(&secondary); }
int odfb_restore_second(void) { return OdRestoreSecondary(&secondary); }
int odfb_present_primary(const uint8_t *pixels, uint32_t pitch)
{
    return OdPresent(&primary, pixels, pitch);
}
int odfb_present_second(const uint8_t *pixels, uint32_t pitch)
{
    return OdPresent(&secondary, pixels, pitch);
}
int odfb_cursor(void)
{
    uint8_t cursor[8] = {4u, 5u, 6u, 255u, 7u, 8u, 9u, 255u};
    return OdCursorShape(&primary, cursor, 2u, 1u, 8u, 1u, 0u) &&
           OdCursorPosition(&primary, 79, 91, 1);
}
void odfb_stop(void)
{
    OdStop(&secondary);
    OdStop(&primary);
}
