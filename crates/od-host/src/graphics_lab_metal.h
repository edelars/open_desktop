#ifndef OD_GRAPHICS_LAB_METAL_H
#define OD_GRAPHICS_LAB_METAL_H
#include <stddef.h>
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct od_graphics_lab_metal od_graphics_lab_metal;
typedef struct { uint64_t event_value; int32_t completion_status; int32_t operation_status; } od_graphics_lab_metal_facts;
int32_t od_graphics_lab_metal_create(od_graphics_lab_metal **out_context);
void od_graphics_lab_metal_destroy(od_graphics_lab_metal *context);
const char *od_graphics_lab_metal_device_name(const od_graphics_lab_metal *context);
// Internal lifecycle probes used by the host recovery path and native tests.
int32_t od_graphics_lab_metal_retired(const od_graphics_lab_metal *context);
// Test-only visibility hold; it does not delay or modify GPU completion.
void od_graphics_lab_metal_hold_retirement_for_test(od_graphics_lab_metal *context, uint32_t hold);
uint64_t od_graphics_lab_metal_event_value_for_test(const od_graphics_lab_metal *context);
void od_graphics_lab_metal_suppress_next_completion_notification_for_test(
    od_graphics_lab_metal *context, uint32_t timeout_ms);
void od_graphics_lab_metal_suppress_next_event_notification_for_test(
    od_graphics_lab_metal *context, uint32_t timeout_ms);
int32_t od_graphics_lab_metal_target(od_graphics_lab_metal *, uint32_t, uint32_t, uint64_t, uint32_t, od_graphics_lab_metal_facts *);
int32_t od_graphics_lab_metal_clear(od_graphics_lab_metal *, uint32_t, uint64_t, uint32_t, od_graphics_lab_metal_facts *);
int32_t od_graphics_lab_metal_present(od_graphics_lab_metal *, uint32_t, uint32_t, uint8_t *, size_t, uint64_t, uint32_t, od_graphics_lab_metal_facts *);
int32_t od_graphics_lab_metal_destroy_target(od_graphics_lab_metal *, od_graphics_lab_metal_facts *);
int32_t od_graphics_lab_metal_create_vertices(od_graphics_lab_metal *, uint32_t, const uint8_t *, size_t);
int32_t od_graphics_lab_metal_create_shader(od_graphics_lab_metal *, uint32_t, uint32_t,
    const uint8_t *, size_t, const uint8_t *, size_t);
int32_t od_graphics_lab_metal_destroy_resource(od_graphics_lab_metal *, uint32_t, uint32_t);
int32_t od_graphics_lab_metal_draw(od_graphics_lab_metal *, uint32_t, uint32_t, uint32_t,
    uint32_t, uint64_t, uint32_t, od_graphics_lab_metal_facts *);
#ifdef __cplusplus
}
#endif
#endif
