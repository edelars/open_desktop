#include "open_desktop/input_abi_v1.h"

#include <CommonCrypto/CommonDigest.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { WIDTH = 640, HEIGHT = 480, FRAME_BYTES = WIDTH * HEIGHT * 4, CHUNK = 1000000 };

static uint8_t *actual_frame;
static uint8_t *expected_frame;

static void die(const char *what, uint32_t status) {
    fprintf(stderr, "FAIL: %s status=%u\n", what, status);
    exit(1);
}

static void put_pixel(size_t x, size_t y, uint8_t red, uint8_t green, uint8_t blue) {
    size_t at = (y * WIDTH + x) * 4;
    expected_frame[at + 0] = blue;
    expected_frame[at + 1] = green;
    expected_frame[at + 2] = red;
    expected_frame[at + 3] = 0;
}

static void fill_rect(size_t x, size_t y, size_t width, size_t height,
                      uint8_t red, uint8_t green, uint8_t blue) {
    for (size_t row = y; row < y + height; ++row)
        for (size_t col = x; col < x + width; ++col)
            put_pixel(col, row, red, green, blue);
}

static void make_expected(uint8_t stage, const uint8_t report[8]) {
    memset(expected_frame, 0, FRAME_BYTES);
    uint8_t red = 0, green = 0, blue = 0;
    if (stage == 1) green = 0xff;
    else if (stage == 2) { green = 0x80; blue = 0xff; }
    else { red = 0xff; green = 0x80; }
    fill_rect(0, 0, WIDTH, 16, red, green, blue);
    for (unsigned bit = 0; bit < 3; ++bit) {
        if ((stage & (1u << bit)) != 0)
            fill_rect(8 + bit * 24, 20, 16, 12, 0xff, 0xff, 0xff);
    }
    for (unsigned byte_index = 0; byte_index < 8; ++byte_index) {
        for (unsigned bit = 0; bit < 8; ++bit) {
            uint8_t value = (report[byte_index] & (1u << bit)) ? 0xff : 0x20;
            fill_rect(8 + byte_index * 24, 48 + bit * 24, 16, 16, value, value, value);
        }
    }
}

static void digest_hex(const uint8_t *bytes, char output[65]) {
    uint8_t digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(bytes, FRAME_BYTES, digest);
    for (size_t i = 0; i < sizeof(digest); ++i)
        snprintf(output + i * 2, 3, "%02x", digest[i]);
    output[64] = 0;
}

static uint32_t read_frame(od_input_machine_handle_v1 machine,
                           od_input_display_info_v1 *info) {
    memset(info, 0, sizeof(*info));
    info->abi_version = OD_INPUT_ABI_VERSION_V1;
    info->struct_size = sizeof(*info);
    uint32_t status = od_input_machine_display_v1(machine, info);
    if (status != OD_INPUT_STATUS_OK_V1) return status;
    if (info->flags != OD_INPUT_DISPLAY_FLAG_ACTIVE_V1 || info->width != WIDTH ||
        info->height != HEIGHT || info->stride != WIDTH * 4 || info->format != 1 ||
        info->mode_epoch == 0) return OD_INPUT_STATUS_INTERNAL_ERROR_V1;
    od_input_display_info_v1 copied = {0};
    copied.abi_version = OD_INPUT_ABI_VERSION_V1;
    copied.struct_size = sizeof(copied);
    return od_input_machine_read_frame_v1(machine, actual_frame, FRAME_BYTES, &copied)
        == OD_INPUT_STATUS_OK_V1 && copied.width == info->width &&
        copied.height == info->height && copied.stride == info->stride &&
        copied.mode_epoch == info->mode_epoch && copied.frame_generation == info->frame_generation
        ? OD_INPUT_STATUS_OK_V1 : OD_INPUT_STATUS_INTERNAL_ERROR_V1;
}

static int has_stage(od_input_machine_handle_v1 machine, uint8_t stage,
                     const uint8_t report[8], od_input_display_info_v1 *info) {
    if (read_frame(machine, info) != OD_INPUT_STATUS_OK_V1) return 0;
    make_expected(stage, report);
    return memcmp(actual_frame, expected_frame, FRAME_BYTES) == 0;
}

static void run_to_stage(od_input_machine_handle_v1 machine, uint8_t stage,
                         const uint8_t report[8], uint64_t minimum_generation,
                         od_input_display_info_v1 *info) {
    for (unsigned attempt = 0; attempt < 96; ++attempt) {
        od_input_run_result_v1 result = {0};
        result.abi_version = OD_INPUT_ABI_VERSION_V1;
        result.struct_size = sizeof(result);
        uint32_t status = od_input_machine_run_v1(machine, CHUNK, &result);
        if (status != OD_INPUT_STATUS_OK_V1) die("run", status);
        if ((attempt & 7u) == 7u)
            fprintf(stderr, "firmware_probe stage=%u instructions=%u000000 outcome=%u\n",
                    stage, attempt + 1, result.outcome);
        if (has_stage(machine, stage, report, info) && info->frame_generation >= minimum_generation) {
            char digest[65];
            digest_hex(actual_frame, digest);
            const char *name = stage == 1 ? "READY" : stage == 2 ? "DOWN" : "UP";
            printf("guest_frame stage=%s width=%u height=%u bytes=%u generation=%" PRIu64
                   " epoch=%" PRIu64 " sha256=%s\n", name, info->width, info->height,
                   FRAME_BYTES, info->frame_generation, info->mode_epoch, digest);
            return;
        }
        if (result.outcome != OD_INPUT_RUN_BUDGET_EXHAUSTED_V1) {
            od_input_display_info_v1 latest = {0};
            uint32_t display_status = read_frame(machine, &latest);
            fprintf(stderr, "firmware_probe stopped outcome=%u retired=%" PRIu64
                    " quanta=%" PRIu64 " display_status=%u generation=%" PRIu64
                    " epoch=%" PRIu64 " top_bgra=%02x%02x%02x%02x\n",
                    result.outcome, result.retired, result.quanta, display_status,
                    latest.frame_generation, latest.mode_epoch,
                    actual_frame[0], actual_frame[1], actual_frame[2], actual_frame[3]);
            die("firmware stopped before expected framebuffer stage", result.outcome);
        }
    }
    die("bounded firmware instruction budget expired before expected stage", stage);
}

static void submit_a(od_input_endpoint_handle_v1 endpoint, uint32_t pressed) {
    od_input_event_v1 event = {0};
    event.abi_version = OD_INPUT_ABI_VERSION_V1;
    event.struct_size = sizeof(event);
    event.kind = 1; /* KEY */
    event.usage_page = 0x07;
    event.usage = 0x04;
    event.value = pressed;
    uint32_t status = od_input_submit_v1(endpoint, &event);
    if (status != OD_INPUT_STATUS_OK_V1) die("submit keyboard edge", status);
}

static od_input_machine_handle_v1 create_machine(const uint8_t *image, size_t image_size,
                                                  od_input_endpoint_handle_v1 *endpoint) {
    od_input_machine_config_v1 config = {0};
    config.abi_version = OD_INPUT_ABI_VERSION_V1;
    config.struct_size = sizeof(config);
    config.flags = OD_INPUT_MACHINE_FLAG_XHCI_V1;
    od_input_machine_handle_v1 machine = 0;
    uint32_t status = od_input_machine_create_v1(image, image_size, &config, &machine);
    if (status != OD_INPUT_STATUS_OK_V1 || machine == 0) die("create xHCI firmware owner", status);
    fprintf(stderr, "created firmware owner\n");
    *endpoint = 0;
    status = od_input_bind_v1(machine, endpoint);
    if (status != OD_INPUT_STATUS_OK_V1 || *endpoint == 0) die("bind input endpoint", status);
    fprintf(stderr, "bound input endpoint\n");
    od_input_endpoint_info_v1 info = {0};
    info.abi_version = OD_INPUT_ABI_VERSION_V1;
    info.struct_size = sizeof(info);
    status = od_input_endpoint_get_info_v1(*endpoint, &info);
    if (status != OD_INPUT_STATUS_OK_V1 ||
        (info.flags & OD_INPUT_ENDPOINT_FLAG_HID_DEVICE_PRESENT_V1) == 0)
        die("xHCI keyboard absent", status);
    return machine;
}

static void cleanup(od_input_machine_handle_v1 machine, od_input_endpoint_handle_v1 endpoint) {
    if (endpoint != 0) {
        uint32_t status = od_input_unbind_v1(endpoint);
        if (status != OD_INPUT_STATUS_OK_V1) die("unbind", status);
    }
    if (machine != 0) {
        uint32_t status = od_input_machine_destroy_v1(machine);
        if (status != OD_INPUT_STATUS_OK_V1) die("destroy", status);
    }
}

int main(int argc, char **argv) {
    if (argc != 2) die("usage: firmware_xhci_input_owner_smoke IMAGE", 0);
    uint32_t abi_version = od_input_abi_version();
    uint64_t capabilities = od_input_abi_capabilities();
    const uint64_t required_capabilities =
        OD_INPUT_CAP_HID_EVENT_QUEUE_V1 | OD_INPUT_CAP_DISPLAY_FRAME_COPY_V1;
    if (abi_version != OD_INPUT_ABI_VERSION_V1 ||
        (capabilities & required_capabilities) != required_capabilities)
        die("runtime input ABI version/capabilities", abi_version);
    FILE *file = fopen(argv[1], "rb");
    if (!file) die("open ODFWIMG1 probe", 0);
    if (fseek(file, 0, SEEK_END) != 0) die("seek image", 0);
    long length = ftell(file);
    if (length != 4 * 1024 * 1024 || fseek(file, 0, SEEK_SET) != 0) die("image size", 0);
    uint8_t *image = malloc((size_t)length);
    actual_frame = malloc(FRAME_BYTES);
    expected_frame = malloc(FRAME_BYTES);
    if (!image || !actual_frame || !expected_frame ||
        fread(image, 1, (size_t)length, file) != (size_t)length) die("read image/buffers", 0);
    memset(actual_frame, 0, FRAME_BYTES);
    fclose(file);

    const uint8_t zero[8] = {0};
    const uint8_t down[8] = {0, 0, 0x04, 0, 0, 0, 0, 0};
    od_input_endpoint_handle_v1 endpoint = 0;
    od_input_machine_handle_v1 machine = create_machine(image, (size_t)length, &endpoint);
    od_input_display_info_v1 ready = {0}, pressed = {0}, released = {0};
    run_to_stage(machine, 1, zero, 1, &ready);
    submit_a(endpoint, 1);
    run_to_stage(machine, 2, down, ready.frame_generation + 1, &pressed);
    if (pressed.mode_epoch != ready.mode_epoch || pressed.frame_generation <= ready.frame_generation)
        die("DOWN frame epoch/generation", (uint32_t)pressed.frame_generation);
    submit_a(endpoint, 0);
    run_to_stage(machine, 3, zero, pressed.frame_generation + 1, &released);
    if (released.mode_epoch != ready.mode_epoch || released.frame_generation <= pressed.frame_generation)
        die("UP frame epoch/generation", (uint32_t)released.frame_generation);
    cleanup(machine, endpoint);
    puts("same LoadedFirmwareBoard received keyboard DOWN/UP over C input ABI; firmware driver DMA reports and frame copies matched\nGUEST_DELIVERY=0 (no guest OS)");

    endpoint = 0;
    machine = create_machine(image, (size_t)length, &endpoint);
    od_input_display_info_v1 negative = {0};
    run_to_stage(machine, 1, zero, 1, &negative);
    uint64_t initial_generation = negative.frame_generation;
    for (unsigned attempt = 0; attempt < 4; ++attempt) {
        od_input_run_result_v1 result = {0};
        result.abi_version = OD_INPUT_ABI_VERSION_V1;
        result.struct_size = sizeof(result);
        uint32_t status = od_input_machine_run_v1(machine, CHUNK, &result);
        if (status != OD_INPUT_STATUS_OK_V1) die("negative run", status);
        if (result.outcome != OD_INPUT_RUN_BUDGET_EXHAUSTED_V1 || result.retired != CHUNK)
            die("negative run did not exhaust the full instruction budget", result.outcome);
    }
    if (!has_stage(machine, 1, zero, &negative) || negative.frame_generation != initial_generation)
        die("no-input run reached non-READY stage", (uint32_t)negative.frame_generation);
    puts("negative bounded run without input stayed at READY; no success report/frame");
    cleanup(machine, endpoint);

    free(expected_frame);
    free(actual_frame);
    free(image);
    return 0;
}
