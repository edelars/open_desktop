#include "open_desktop/input_abi_v1.h"

#include <CommonCrypto/CommonDigest.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

enum { WIDTH = 640, HEIGHT = 480, FRAME_BYTES = WIDTH * HEIGHT * 4, CHUNK = 1000000 };
enum { STAGE_READY = 1, STAGE_DOWN = 2, STAGE_UP = 3, STAGE_NO_INPUT = 4 };
enum { PROBE_DATA_BYTES = 44, NO_INPUT_POLLS_REQUIRED = 4, MAX_STAGE_CHUNKS = 96 };
static const uint64_t EFI_NOT_READY = UINT64_C(0x8000000000000006);
static const uint8_t REPORT_A_DOWN[8] = {0, 0, 0x04, 0, 0, 0, 0, 0};
static const uint8_t REPORT_A_UP[8] = {0};

static uint8_t *actual_frame;
static uint8_t *expected_frame;
static uint64_t cached_generation = UINT64_MAX;
static uint64_t cached_epoch = UINT64_MAX;

typedef struct ProbeSnapshot {
    uint8_t stage;
    uint64_t last_status;
    uint16_t last_scan_code;
    uint16_t last_unicode_char;
    uint32_t success_count;
    uint32_t not_ready_count;
    uint32_t raw_report_count;
    uint32_t no_input_poll_count;
    uint8_t reports[2][8];
} ProbeSnapshot;

static void die(const char *what, uint32_t detail) {
    fprintf(stderr, "FAIL: %s detail=%u\n", what, detail);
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

static void encode_snapshot(const ProbeSnapshot *snapshot, uint8_t bytes[PROBE_DATA_BYTES]) {
    memset(bytes, 0, PROBE_DATA_BYTES);
    uint64_t status = snapshot->last_status;
    memcpy(bytes + 0, &status, sizeof(status));
    memcpy(bytes + 8, &snapshot->last_scan_code, sizeof(snapshot->last_scan_code));
    memcpy(bytes + 10, &snapshot->last_unicode_char, sizeof(snapshot->last_unicode_char));
    memcpy(bytes + 12, &snapshot->success_count, sizeof(snapshot->success_count));
    memcpy(bytes + 16, &snapshot->not_ready_count, sizeof(snapshot->not_ready_count));
    memcpy(bytes + 20, &snapshot->raw_report_count, sizeof(snapshot->raw_report_count));
    memcpy(bytes + 24, &snapshot->no_input_poll_count, sizeof(snapshot->no_input_poll_count));
    memcpy(bytes + 28, snapshot->reports[0], 8);
    memcpy(bytes + 36, snapshot->reports[1], 8);
}

static void make_expected(const ProbeSnapshot *snapshot) {
    memset(expected_frame, 0, FRAME_BYTES);
    uint8_t red = 0, green = 0, blue = 0;
    switch (snapshot->stage) {
        case STAGE_READY: green = 0xff; break;
        case STAGE_DOWN: green = 0x80; blue = 0xff; break;
        case STAGE_UP: red = 0xff; green = 0x80; break;
        case STAGE_NO_INPUT: red = 0xff; blue = 0xff; break;
        default: die("unknown frame stage", snapshot->stage);
    }
    fill_rect(0, 0, WIDTH, 16, red, green, blue);
    for (unsigned bit = 0; bit < 3; ++bit) {
        if ((snapshot->stage & (1u << bit)) != 0)
            fill_rect(8 + bit * 24, 20, 16, 12, 0xff, 0xff, 0xff);
    }
    uint8_t bytes[PROBE_DATA_BYTES];
    encode_snapshot(snapshot, bytes);
    for (unsigned byte_index = 0; byte_index < PROBE_DATA_BYTES; ++byte_index) {
        for (unsigned bit = 0; bit < 8; ++bit) {
            uint8_t value = (bytes[byte_index] & (1u << bit)) ? 0xff : 0x20;
            fill_rect(8 + byte_index * 14, 48 + bit * 18, 10, 12, value, value, value);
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

static int identify_stage(const uint8_t *frame) {
    const uint8_t *pixel = frame;
    if (pixel[0] == 0 && pixel[1] == 0xff && pixel[2] == 0) return STAGE_READY;
    if (pixel[0] == 0xff && pixel[1] == 0x80 && pixel[2] == 0) return STAGE_DOWN;
    if (pixel[0] == 0 && pixel[1] == 0x80 && pixel[2] == 0xff) return STAGE_UP;
    if (pixel[0] == 0xff && pixel[1] == 0 && pixel[2] == 0xff) return STAGE_NO_INPUT;
    return 0;
}

static int pixel_is(size_t x, size_t y, uint8_t value) {
    size_t at = (y * WIDTH + x) * 4;
    return actual_frame[at] == value && actual_frame[at + 1] == value &&
        actual_frame[at + 2] == value && actual_frame[at + 3] == 0;
}

static void decode_snapshot(ProbeSnapshot *snapshot) {
    uint8_t bytes[PROBE_DATA_BYTES] = {0};
    for (unsigned byte_index = 0; byte_index < PROBE_DATA_BYTES; ++byte_index) {
        for (unsigned bit = 0; bit < 8; ++bit) {
            size_t x = 8 + byte_index * 14 + 2;
            size_t y = 48 + bit * 18 + 2;
            if (pixel_is(x, y, 0xff)) bytes[byte_index] |= (uint8_t)(1u << bit);
            else if (!pixel_is(x, y, 0x20)) die("frame snapshot cell color", byte_index);
        }
    }
    memcpy(&snapshot->last_status, bytes + 0, sizeof(snapshot->last_status));
    memcpy(&snapshot->last_scan_code, bytes + 8, sizeof(snapshot->last_scan_code));
    memcpy(&snapshot->last_unicode_char, bytes + 10, sizeof(snapshot->last_unicode_char));
    memcpy(&snapshot->success_count, bytes + 12, sizeof(snapshot->success_count));
    memcpy(&snapshot->not_ready_count, bytes + 16, sizeof(snapshot->not_ready_count));
    memcpy(&snapshot->raw_report_count, bytes + 20, sizeof(snapshot->raw_report_count));
    memcpy(&snapshot->no_input_poll_count, bytes + 24, sizeof(snapshot->no_input_poll_count));
    memcpy(snapshot->reports[0], bytes + 28, 8);
    memcpy(snapshot->reports[1], bytes + 36, 8);
}

static void validate_snapshot(const ProbeSnapshot *snapshot) {
    const uint8_t zero[8] = {0};
    switch (snapshot->stage) {
        case STAGE_READY:
            if (snapshot->last_status != EFI_NOT_READY || snapshot->last_scan_code != 0 ||
                snapshot->last_unicode_char != 0 || snapshot->success_count != 0 ||
                snapshot->not_ready_count == 0 || snapshot->raw_report_count != 0 ||
                snapshot->no_input_poll_count != 0 || memcmp(snapshot->reports[0], zero, 8) != 0 ||
                memcmp(snapshot->reports[1], zero, 8) != 0)
                die("READY must encode one actual NOT_READY and no key/report", snapshot->last_status);
            break;
        case STAGE_NO_INPUT:
            if (snapshot->last_status != EFI_NOT_READY || snapshot->last_scan_code != 0 ||
                snapshot->last_unicode_char != 0 || snapshot->success_count != 0 ||
                snapshot->not_ready_count < NO_INPUT_POLLS_REQUIRED + 1 ||
                snapshot->raw_report_count != 0 ||
                snapshot->no_input_poll_count != NO_INPUT_POLLS_REQUIRED ||
                memcmp(snapshot->reports[0], zero, 8) != 0 || memcmp(snapshot->reports[1], zero, 8) != 0)
                die("no-input frame must encode four actual NOT_READY polls", snapshot->not_ready_count);
            break;
        case STAGE_DOWN:
            if (snapshot->last_status != 0 || snapshot->last_scan_code != 0 ||
                snapshot->last_unicode_char != 0x0061 || snapshot->success_count != 1 ||
                snapshot->not_ready_count == 0 || snapshot->raw_report_count != 1 ||
                memcmp(snapshot->reports[0], REPORT_A_DOWN, 8) != 0 ||
                memcmp(snapshot->reports[1], zero, 8) != 0)
                die("DOWN must encode one EFI_SUCCESS for scan0/unicode a and raw DOWN", snapshot->last_status);
            break;
        case STAGE_UP:
            if (snapshot->last_status != EFI_NOT_READY || snapshot->last_scan_code != 0 ||
                snapshot->last_unicode_char != 0x0061 || snapshot->success_count != 1 ||
                snapshot->not_ready_count < 2 || snapshot->raw_report_count != 2 ||
                memcmp(snapshot->reports[0], REPORT_A_DOWN, 8) != 0 ||
                memcmp(snapshot->reports[1], REPORT_A_UP, 8) != 0)
                die("UP must encode a fresh NOT_READY after raw UP with no duplicate key", snapshot->last_status);
            break;
        default:
            die("unknown stage in decoded snapshot", snapshot->stage);
    }
}

static int read_probe_frame(od_input_machine_handle_v1 machine,
                            od_input_display_info_v1 *info, ProbeSnapshot *snapshot) {
    od_input_display_info_v1 current = {0};
    current.abi_version = OD_INPUT_ABI_VERSION_V1;
    current.struct_size = sizeof(current);
    if (od_input_machine_display_v1(machine, &current) != OD_INPUT_STATUS_OK_V1 ||
        current.flags != OD_INPUT_DISPLAY_FLAG_ACTIVE_V1 || current.width != WIDTH ||
        current.height != HEIGHT || current.stride != WIDTH * 4 || current.format != 1 ||
        current.mode_epoch == 0)
        return 0;
    // Boot spends many bounded instruction chunks with the same framebuffer.
    // Read the pixel copy only when its generation or mode epoch changes.
    if (current.frame_generation == cached_generation && current.mode_epoch == cached_epoch)
        return 0;
    if (read_frame(machine, info) != OD_INPUT_STATUS_OK_V1) return 0;
    cached_generation = info->frame_generation;
    cached_epoch = info->mode_epoch;
    int stage = identify_stage(actual_frame);
    if (stage == 0) return 0;
    memset(snapshot, 0, sizeof(*snapshot));
    snapshot->stage = (uint8_t)stage;
    decode_snapshot(snapshot);
    validate_snapshot(snapshot);
    make_expected(snapshot);
    if (memcmp(actual_frame, expected_frame, FRAME_BYTES) != 0)
        die("frame bytes disagree with encoded status/key/count/report values", (uint32_t)stage);
    return 1;
}

static void print_frame(const ProbeSnapshot *snapshot, const od_input_display_info_v1 *info) {
    char digest[65];
    digest_hex(actual_frame, digest);
    const char *name = snapshot->stage == STAGE_READY ? "READY" :
        snapshot->stage == STAGE_DOWN ? "DOWN" : snapshot->stage == STAGE_UP ? "UP" : "NO_INPUT";
    printf("guest_frame stage=%s efi_status=0x%" PRIx64 " scan=%u unicode=0x%04x success=%u not_ready=%u raw=%u no_input=%u width=%u height=%u bytes=%u generation=%" PRIu64 " epoch=%" PRIu64 " sha256=%s\n",
           name, snapshot->last_status, snapshot->last_scan_code, snapshot->last_unicode_char,
           snapshot->success_count, snapshot->not_ready_count, snapshot->raw_report_count,
           snapshot->no_input_poll_count, info->width, info->height, FRAME_BYTES,
           info->frame_generation, info->mode_epoch, digest);
}

static void run_to_stage(od_input_machine_handle_v1 machine, uint8_t target_stage,
                         uint64_t minimum_generation, od_input_display_info_v1 *info,
                         ProbeSnapshot *snapshot) {
    for (unsigned attempt = 0; attempt < MAX_STAGE_CHUNKS; ++attempt) {
        od_input_run_result_v1 result = {0};
        result.abi_version = OD_INPUT_ABI_VERSION_V1;
        result.struct_size = sizeof(result);
        uint32_t status = od_input_machine_run_v1(machine, CHUNK, &result);
        if (status != OD_INPUT_STATUS_OK_V1) die("run", status);
        int found = read_probe_frame(machine, info, snapshot);
        if (found && snapshot->stage == target_stage && info->frame_generation >= minimum_generation) {
            print_frame(snapshot, info);
            return;
        }
        if (result.outcome != OD_INPUT_RUN_BUDGET_EXHAUSTED_V1)
            die("firmware stopped before expected framebuffer stage", result.outcome);
        if (result.retired != CHUNK)
            die("run did not consume the full bounded instruction chunk", (uint32_t)result.retired);
        if ((attempt & 7u) == 7u)
            fprintf(stderr, "firmware_probe target_stage=%u instructions=%u000000\n",
                    target_stage, attempt + 1);
    }
    die("bounded firmware instruction budget expired before expected stage", target_stage);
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
    *endpoint = 0;
    status = od_input_bind_v1(machine, endpoint);
    if (status != OD_INPUT_STATUS_OK_V1 || *endpoint == 0) die("bind input endpoint", status);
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

    od_input_endpoint_handle_v1 endpoint = 0;
    cached_generation = UINT64_MAX;
    cached_epoch = UINT64_MAX;
    od_input_machine_handle_v1 machine = create_machine(image, (size_t)length, &endpoint);
    od_input_display_info_v1 ready = {0}, pressed = {0}, released = {0};
    ProbeSnapshot ready_state = {0}, pressed_state = {0}, released_state = {0};
    run_to_stage(machine, STAGE_READY, 1, &ready, &ready_state);
    submit_a(endpoint, 1);
    run_to_stage(machine, STAGE_DOWN, ready.frame_generation + 1, &pressed, &pressed_state);
    if (pressed.mode_epoch != ready.mode_epoch || pressed.frame_generation <= ready.frame_generation)
        die("DOWN frame epoch/generation", (uint32_t)pressed.frame_generation);
    submit_a(endpoint, 0);
    run_to_stage(machine, STAGE_UP, pressed.frame_generation + 1, &released, &released_state);
    if (released.mode_epoch != ready.mode_epoch || released.frame_generation <= pressed.frame_generation)
        die("UP frame epoch/generation", (uint32_t)released.frame_generation);
    cleanup(machine, endpoint);
    puts("C owner confirmed raw xHCI reports and UEFI ReadKeyStroke: one success for 'a', then fresh NOT_READY after UP; GUEST_DELIVERY=0");

    endpoint = 0;
    cached_generation = UINT64_MAX;
    cached_epoch = UINT64_MAX;
    machine = create_machine(image, (size_t)length, &endpoint);
    od_input_display_info_v1 negative_ready = {0}, no_input = {0};
    ProbeSnapshot negative_ready_state = {0}, no_input_state = {0};
    run_to_stage(machine, STAGE_READY, 1, &negative_ready, &negative_ready_state);
    int reached_no_input = 0;
    for (unsigned attempt = 0; attempt < 16; ++attempt) {
        od_input_run_result_v1 result = {0};
        result.abi_version = OD_INPUT_ABI_VERSION_V1;
        result.struct_size = sizeof(result);
        uint32_t status = od_input_machine_run_v1(machine, CHUNK, &result);
        if (status != OD_INPUT_STATUS_OK_V1) die("negative run", status);
        if (result.outcome != OD_INPUT_RUN_BUDGET_EXHAUSTED_V1 || result.retired != CHUNK)
            die("negative poll run did not exhaust full budget", result.outcome);
        if (read_probe_frame(machine, &no_input, &no_input_state) &&
            no_input_state.stage == STAGE_NO_INPUT &&
            no_input.frame_generation > negative_ready.frame_generation) {
            print_frame(&no_input_state, &no_input);
            reached_no_input = 1;
            break;
        }
    }
    if (!reached_no_input)
        die("bounded no-input polls did not publish fresh evidence", 0);
    cleanup(machine, endpoint);

    free(expected_frame);
    free(actual_frame);
    free(image);
    return 0;
}
