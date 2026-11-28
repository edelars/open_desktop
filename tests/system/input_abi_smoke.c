#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "open_desktop/input_abi_v1.h"
#include "open_desktop/display_abi_v1.h"

static void put16(uint8_t *p, uint16_t value) {
    p[0] = (uint8_t)value;
    p[1] = (uint8_t)(value >> 8);
}

static void put32(uint8_t *p, uint32_t value) {
    for (unsigned i = 0; i < 4; ++i) p[i] = (uint8_t)(value >> (i * 8));
}

static void put64(uint8_t *p, uint64_t value) {
    for (unsigned i = 0; i < 8; ++i) p[i] = (uint8_t)(value >> (i * 8));
}

static uint32_t crc32_ieee(const uint8_t *bytes, size_t length) {
    uint32_t crc = UINT32_MAX;
    for (size_t i = 0; i < length; ++i) {
        crc ^= bytes[i];
        for (unsigned bit = 0; bit < 8; ++bit)
            crc = (crc & 1) ? (crc >> 1) ^ UINT32_C(0xedb88320) : crc >> 1;
    }
    return ~crc;
}

static uint8_t *make_hlt_image(void) {
    const size_t size = (size_t)OD_INPUT_FIRMWARE_IMAGE_BYTES_V1;
    uint8_t *image = (uint8_t *)calloc(size, 1);
    assert(image != NULL);
    memcpy(image, "ODFWIMG1", 8);
    put32(image + 0x08, 1);
    put32(image + 0x0c, 0x40);
    put64(image + 0x10, size);
    put64(image + 0x18, UINT64_C(0x00200000));
    put64(image + 0x20, 0x40);
    put16(image + 0x28, 1);
    image[0x40] = 0xf4;
    put32(image + 0x30, crc32_ieee(image, size));
    return image;
}

int main(void) {
    assert(sizeof(od_input_event_v1) == OD_INPUT_EVENT_SIZE_V1);
    assert(_Alignof(od_input_event_v1) == 8);
    assert(sizeof(od_input_endpoint_info_v1) == OD_INPUT_ENDPOINT_INFO_SIZE_V1);
    assert(_Alignof(od_input_endpoint_info_v1) == 8);
    assert(od_input_abi_version() == OD_INPUT_ABI_VERSION_V1);
    assert(od_input_abi_capabilities() ==
           (OD_INPUT_CAP_HID_EVENT_QUEUE_V1 | OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1));

    od_display_session_config display_config = {
        .abi_version = OD_DISPLAY_ABI_VERSION_V1,
        .struct_size = sizeof(od_display_session_config),
        .profile = OD_DISPLAY_PROFILE_TEST_PATTERN,
        .reserved = 0,
    };
    od_display_session *display_session = NULL;
    assert(od_display_session_create(&display_config, &display_session) == OD_DISPLAY_STATUS_OK);

    uint8_t *image = make_hlt_image();
    od_input_machine_config_v1 config = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(od_input_machine_config_v1),
        .flags = OD_INPUT_MACHINE_FLAG_XHCI_V1,
        .reserved = 0,
    };
    od_input_machine_handle_v1 machine = 0;
    assert(od_input_machine_create_v1(image, OD_INPUT_FIRMWARE_IMAGE_BYTES_V1,
                                     &config, &machine) == OD_INPUT_STATUS_OK_V1);
    free(image);

    od_input_display_info_v1 display = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(display),
    };
    assert(od_input_machine_display_v1(machine, &display) == OD_INPUT_STATUS_OK_V1);
    assert((display.flags & OD_INPUT_DISPLAY_FLAG_ACTIVE_V1) == 0);
    uint8_t no_frame[16];
    memset(no_frame, 0xa5, sizeof(no_frame));
    od_input_display_info_v1 no_frame_info = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(no_frame_info),
        .width = UINT32_C(0xfeed),
    };
    assert(od_input_machine_read_frame_v1(machine, no_frame, sizeof(no_frame), &no_frame_info) ==
           OD_INPUT_STATUS_STALE_EVENT_V1);
    for (size_t i = 0; i < sizeof(no_frame); ++i) assert(no_frame[i] == 0xa5);
    assert(no_frame_info.width == UINT32_C(0xfeed));

    od_input_endpoint_handle_v1 endpoint = 0;
    assert(od_input_bind_v1(machine, &endpoint) == OD_INPUT_STATUS_OK_V1);
    od_input_endpoint_info_v1 info = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(info),
    };
    assert(od_input_endpoint_get_info_v1(endpoint, &info) == OD_INPUT_STATUS_OK_V1);
    assert((info.flags & OD_INPUT_ENDPOINT_FLAG_HID_DEVICE_PRESENT_V1) != 0);

    od_input_event_v1 key = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(key),
        .kind = OD_INPUT_EVENT_KEY_V1,
        .usage_page = 7,
        .usage = 4,
        .value = 1,
    };
    assert(od_input_submit_v1(endpoint, &key) == OD_INPUT_STATUS_OK_V1);
    od_input_run_result_v1 run = {
        .abi_version = OD_INPUT_ABI_VERSION_V1,
        .struct_size = sizeof(run),
    };
    assert(od_input_machine_run_v1(machine, 8, &run) == OD_INPUT_STATUS_OK_V1);
    assert(run.outcome == OD_INPUT_RUN_HALTED_V1);
    assert(run.retired == 1);
    /* Display ABI handles and input tokens have separate numeric domains. */
    assert(od_input_machine_run_v1((uint64_t)(uintptr_t)display_session, 1, &run) ==
           OD_INPUT_STATUS_INVALID_HANDLE_V1);

    key.reserved[0] = 1;
    assert(od_input_submit_v1(endpoint, &key) == OD_INPUT_STATUS_INVALID_ARGUMENT_V1);
    assert(od_input_unbind_v1(endpoint) == OD_INPUT_STATUS_OK_V1);
    assert(od_input_unbind_v1(endpoint) == OD_INPUT_STATUS_INVALID_HANDLE_V1);
    assert(od_input_machine_destroy_v1(machine) == OD_INPUT_STATUS_OK_V1);
    assert(od_input_machine_destroy_v1(machine) == OD_INPUT_STATUS_INVALID_HANDLE_V1);
    assert(od_display_session_destroy(display_session) == OD_DISPLAY_STATUS_OK);
    return 0;
}
