#pragma once

#include <stdint.h>
#include "../../drivers/display/src/resize.h"

namespace display_resize {

constexpr uint32_t framebuffer_bytes = 0x02400000u;
constexpr uint32_t max_width = 4096u;
constexpr uint32_t max_height = 2304u;
constexpr uint32_t confirmation_poll_limit = 20u;

enum class TestModeResult {
    supported,
    unsupported,
    error
};

struct Backend {
    void* context;
    bool (*query)(void*, OD_RESIZE_ESCAPE*);
    TestModeResult (*test_mode)(void*, uint32_t, uint32_t);
    bool (*apply_mode)(void*, uint32_t, uint32_t);
    bool (*reply)(void*, uint32_t, uint64_t, OD_RESIZE_ESCAPE*);
};

struct State {
    uint32_t adapter_luid_low = 0;
    uint32_t adapter_luid_high = 0;
    uint16_t device_name[32]{};
    uint32_t device_name_length = 0;
    uint64_t awaiting_sequence = 0;
    uint32_t awaiting_width = 0;
    uint32_t awaiting_height = 0;
    uint32_t pending_polls = 0;
    bool has_identity = false;
    bool awaiting_driver = false;

    void reset_request() {
        awaiting_sequence = 0;
        awaiting_width = 0;
        awaiting_height = 0;
        pending_polls = 0;
        awaiting_driver = false;
    }

    void reset() {
        adapter_luid_low = 0;
        adapter_luid_high = 0;
        for (uint32_t i = 0; i < 32; ++i) device_name[i] = 0;
        device_name_length = 0;
        has_identity = false;
        reset_request();
    }

    bool bind(uint32_t luid_low, uint32_t luid_high, const uint16_t* name) {
        if (name == nullptr) return false;
        uint32_t length = 0;
        while (length < 32 && name[length] != 0) ++length;
        if (length == 32) return false;
        bool same = has_identity && adapter_luid_low == luid_low &&
            adapter_luid_high == luid_high && device_name_length == length;
        if (same) {
            for (uint32_t i = 0; i < length; ++i) {
                if (device_name[i] != name[i]) { same = false; break; }
            }
        }
        if (!same) {
            reset_request();
            adapter_luid_low = luid_low;
            adapter_luid_high = luid_high;
            device_name_length = length;
            for (uint32_t i = 0; i <= length; ++i) device_name[i] = name[i];
            has_identity = true;
        }
        return true;
    }

    void remember_success(const OD_RESIZE_ESCAPE& request) {
        awaiting_sequence = request.sequence;
        awaiting_width = request.width;
        awaiting_height = request.height;
        pending_polls = 0;
        awaiting_driver = true;
    }
};

enum class Outcome {
    no_request,
    applied,
    awaiting_driver,
    declined,
    unsupported,
    failed,
    superseded,
    error
};

inline bool valid_dimensions(uint32_t width, uint32_t height) {
    constexpr uint32_t max_pixels = framebuffer_bytes / 4u;
    return width != 0 && height != 0 && width <= max_width && height <= max_height &&
           width <= max_pixels &&
           height <= max_pixels / width;
}

inline bool valid_header(const OD_RESIZE_ESCAPE& message, uint32_t operation) {
    return message.magic == OD_RESIZE_MAGIC &&
           message.size == sizeof(OD_RESIZE_ESCAPE) &&
           message.version == OD_RESIZE_VERSION &&
           message.operation == operation && message.reserved == 0;
}

inline bool query(Backend* backend, OD_RESIZE_ESCAPE* response) {
    *response = {};
    response->magic = OD_RESIZE_MAGIC;
    response->size = sizeof(*response);
    response->version = OD_RESIZE_VERSION;
    response->operation = OD_RESIZE_QUERY;
    if (!backend->query(backend->context, response) ||
        !valid_header(*response, OD_RESIZE_QUERY)) return false;
    if (response->result == OD_RESIZE_RESULT_NONE) {
        return response->sequence == 0 && response->width == 0 && response->height == 0;
    }
    return response->result == OD_RESIZE_RESULT_PENDING && response->sequence != 0 &&
           valid_dimensions(response->width, response->height);
}

inline bool same_request(const OD_RESIZE_ESCAPE& left, const OD_RESIZE_ESCAPE& right) {
    return left.result == OD_RESIZE_RESULT_PENDING &&
           right.result == OD_RESIZE_RESULT_PENDING && left.sequence == right.sequence &&
           left.width == right.width && left.height == right.height;
}

inline Outcome reply_if_current(Backend* backend, uint32_t operation,
                                const OD_RESIZE_ESCAPE& request) {
    OD_RESIZE_ESCAPE current{};
    if (!query(backend, &current)) return Outcome::error;
    if (!same_request(request, current)) return Outcome::superseded;

    OD_RESIZE_ESCAPE response{};
    response.magic = OD_RESIZE_MAGIC;
    response.size = sizeof(response);
    response.version = OD_RESIZE_VERSION;
    response.operation = operation;
    response.sequence = request.sequence;
    if (!backend->reply(backend->context, operation, request.sequence, &response) ||
        !valid_header(response, operation) || response.sequence != request.sequence ||
        (response.result != OD_RESIZE_RESULT_ACCEPTED &&
         response.result != OD_RESIZE_RESULT_STALE) ||
        response.width != 0 || response.height != 0) return Outcome::error;
    if (response.result == OD_RESIZE_RESULT_STALE) return Outcome::superseded;
    if (operation == OD_RESIZE_DECLINE) return Outcome::declined;
    if (operation == OD_RESIZE_UNSUPPORTED) return Outcome::unsupported;
    return Outcome::failed;
}

inline Outcome poll(State* state, Backend* backend, bool present,
                    uint32_t luid_low, uint32_t luid_high, const uint16_t* device_name) {
    if (state == nullptr || backend == nullptr || backend->query == nullptr ||
        backend->test_mode == nullptr || backend->apply_mode == nullptr ||
        backend->reply == nullptr) return Outcome::error;
    if (!present) {
        state->reset();
        return Outcome::no_request;
    }
    if (!state->bind(luid_low, luid_high, device_name)) return Outcome::error;

    OD_RESIZE_ESCAPE request{};
    if (!query(backend, &request)) return Outcome::error;
    if (request.result == OD_RESIZE_RESULT_NONE) {
        state->reset_request();
        return Outcome::no_request;
    }
    if (state->awaiting_driver) {
        if (state->awaiting_sequence == request.sequence &&
            state->awaiting_width == request.width && state->awaiting_height == request.height) {
            if (state->pending_polls < confirmation_poll_limit) {
                ++state->pending_polls;
                return Outcome::awaiting_driver;
            }
            const Outcome result = reply_if_current(backend, OD_RESIZE_FAIL, request);
            if (result != Outcome::error) state->reset_request();
            return result;
        }
        state->reset_request();
    }

    const TestModeResult test = backend->test_mode(
        backend->context, request.width, request.height);
    if (test != TestModeResult::supported) {
        const uint32_t operation = test == TestModeResult::unsupported
            ? OD_RESIZE_UNSUPPORTED : OD_RESIZE_FAIL;
        const Outcome result = reply_if_current(backend, operation, request);
        return result;
    }

    OD_RESIZE_ESCAPE current{};
    if (!query(backend, &current)) return Outcome::error;
    if (!same_request(request, current)) return Outcome::superseded;
    if (!backend->apply_mode(backend->context, request.width, request.height)) {
        const Outcome result = reply_if_current(backend, OD_RESIZE_FAIL, request);
        return result;
    }

    state->remember_success(request);
    return Outcome::applied;
}

}
