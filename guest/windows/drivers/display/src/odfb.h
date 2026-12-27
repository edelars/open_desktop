#ifndef ODFB_H
#define ODFB_H

#include <stddef.h>
#include <stdint.h>

#define OD_MODE_LIMIT 64u
#define OD_MODE_REQUEST_FAILED 0
#define OD_MODE_REQUEST_COMPLETED 1
#define OD_MODE_REQUEST_STALE 2

typedef struct {
    uint32_t width;
    uint32_t height;
} OD_MODE;

typedef struct {
    void *context;
    uint32_t (*read)(void *context, uint32_t offset);
    void (*write)(void *context, uint32_t offset, uint32_t value);
    void (*barrier)(void *context);
    volatile uint32_t *frame;
    uint64_t physical;
    uint32_t size;
} OD_IO;

typedef struct {
    OD_IO io;
    OD_MODE modes[OD_MODE_LIMIT];
    uint32_t count;
    uint32_t caps;
    OD_MODE active;
    uint32_t max_width;
    uint32_t max_height;
    uint32_t formats;
    uint32_t frame_size;
    uint32_t cursor_max_width;
    uint32_t cursor_max_height;
    uint32_t cursor_formats;
    uint32_t started;
    uint32_t active_valid;
    uint32_t cursor_image_valid;
    uint32_t cursor_visible;
    uint32_t reset_pending;
    uint32_t register_base;
    uint32_t secondary;
    uint32_t disabled;
    uint64_t pending_seq;
    OD_MODE pending_mode;
} OD_DEVICE;

/* Most entry points return 1 on success and 0 on failure. Calls for one device
 * must be serialized by the OS adapter. Cursor pixels are premultiplied BGRA. */
int OdStart(OD_DEVICE *device, const OD_IO *io);
int OdStartSecondary(OD_DEVICE *second, const OD_DEVICE *primary, const OD_IO *io);
int OdDisableSecondary(OD_DEVICE *second);
int OdRestoreSecondary(OD_DEVICE *second);
/* Completion returns FAILED, COMPLETED, or STALE. COMPLETED means the device
 * accepted the response (including a decline/failure reason), not acceptance
 * of the requested mode itself. STALE means the device rejected the sequence
 * as stale and the matching local pending request was cleared. */
int OdCompleteModeRequest(OD_DEVICE *device, uint64_t seq, uint32_t reason);
void OdStop(OD_DEVICE *device);
int OdSetMode(OD_DEVICE *device, uint32_t width, uint32_t height);
int OdPresent(OD_DEVICE *device, const void *pixels, uint32_t pitch);
int OdBlank(OD_DEVICE *device);
int OdPoll(OD_DEVICE *device);
int OdCursorShape(OD_DEVICE *device, const void *pixels, uint32_t width,
                  uint32_t height, uint32_t pitch, uint32_t hot_x,
                  uint32_t hot_y);
int OdCursorPosition(OD_DEVICE *device, int32_t x, int32_t y, int visible);

#endif
