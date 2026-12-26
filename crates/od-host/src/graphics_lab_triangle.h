#ifndef OD_GRAPHICS_LAB_TRIANGLE_H
#define OD_GRAPHICS_LAB_TRIANGLE_H
#include <stddef.h>
#include <stdint.h>
typedef struct od_graphics_lab_triangle_session od_graphics_lab_triangle_session;
typedef struct {
    uint64_t event_value;
    uint32_t command_completed;
    uint32_t vertex_compile_count;
    uint32_t fragment_compile_count;
    uint32_t pipeline_create_count;
} od_graphics_lab_triangle_facts;
int32_t od_graphics_lab_triangle_create(od_graphics_lab_triangle_session **out_session);
void od_graphics_lab_triangle_destroy(od_graphics_lab_triangle_session *session);
uint32_t od_graphics_lab_triangle_last_committed_fault_mask_for_test(
    od_graphics_lab_triangle_session *session);
int32_t od_graphics_lab_triangle_draw(
    od_graphics_lab_triangle_session *session,
    const uint8_t *vertex_tokens, size_t vertex_tokens_len,
    const uint8_t *fragment_tokens, size_t fragment_tokens_len,
    const uint8_t *vertex_msl, size_t vertex_msl_len,
    const uint8_t *fragment_msl, size_t fragment_msl_len,
    const uint8_t vertices[36], uint32_t clear_rgba, uint32_t clockwise_front,
    uint64_t vertex_key_hint, uint64_t fragment_key_hint, uint64_t pipeline_key_hint,
    uint8_t *out_bgrx, size_t out_len, uint32_t timeout_ms,
    od_graphics_lab_triangle_facts *out_facts);
#endif
