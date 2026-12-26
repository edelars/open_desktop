#include "odfb.h"

/* This shim owns one serialized device. It is intentionally not reusable across
 * concurrent tests or guests; the Rust test keeps its MachineBus alive until stop. */
static OD_DEVICE board;

int odfb_start(void *context,
               uint32_t (*read_reg)(void *, uint32_t),
               void (*write_reg)(void *, uint32_t, uint32_t),
               void (*barrier)(void *), uint32_t *frame)
{
    OD_IO io = {context, read_reg, write_reg, barrier, frame,
                0xf8000000ull, 0x02400000u};
    return OdStart(&board, &io) ? (int)board.count : 0;
}

int odfb_set_mode(void)
{
    return OdSetMode(&board, 800u, 600u);
}

int odfb_poll(void)
{
    return OdPoll(&board);
}

int odfb_reset_pending(void)
{
    return board.reset_pending != 0u;
}

int odfb_present(const uint8_t *pixels)
{
    int result = OdPresent(&board, pixels, 3208u);
    if (result != 0 && board.reset_pending != 0u) {
        board.reset_pending = 0u;
    }
    return result;
}

int odfb_cursor(void)
{
    uint8_t cursor[8] = {4u, 5u, 6u, 255u, 7u, 8u, 9u, 255u};
    return OdCursorShape(&board, cursor, 2u, 1u, 8u, 1u, 0u) &&
           OdCursorPosition(&board, 79, 91, 1);
}

void odfb_stop(void)
{
    OdStop(&board);
}
