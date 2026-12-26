#include "../agent/src/display_resize.hpp"

#include <assert.h>

struct Fake {
    OD_RESIZE_ESCAPE queries[4]{};
    unsigned query_count = 0;
    unsigned query_index = 0;
    bool repeat_last = false;
    unsigned tests = 0;
    unsigned applies = 0;
    unsigned replies = 0;
    display_resize::TestModeResult test_result = display_resize::TestModeResult::supported;
    bool apply_ok = true;
    bool reply_ok = true;
    bool bad_reply_size = false;
    bool bad_reply_sequence = false;
    uint32_t reply_result = OD_RESIZE_RESULT_ACCEPTED;
    uint32_t reply_operation = 0;
    uint64_t reply_sequence = 0;
};

static OD_RESIZE_ESCAPE pending(uint64_t sequence, uint32_t width, uint32_t height) {
    OD_RESIZE_ESCAPE result{};
    result.magic = OD_RESIZE_MAGIC;
    result.size = sizeof(result);
    result.version = OD_RESIZE_VERSION;
    result.operation = OD_RESIZE_QUERY;
    result.result = OD_RESIZE_RESULT_PENDING;
    result.sequence = sequence;
    result.width = width;
    result.height = height;
    return result;
}

static bool fake_query(void* context, OD_RESIZE_ESCAPE* response) {
    Fake* fake = static_cast<Fake*>(context);
    if (fake->query_index >= fake->query_count) {
        if (!fake->repeat_last || fake->query_count == 0) return false;
        *response = fake->queries[fake->query_count - 1];
        return true;
    }
    *response = fake->queries[fake->query_index++];
    return true;
}

static display_resize::TestModeResult fake_test(void* context, uint32_t, uint32_t) {
    Fake* fake = static_cast<Fake*>(context);
    ++fake->tests;
    return fake->test_result;
}

static bool fake_apply(void* context, uint32_t, uint32_t) {
    Fake* fake = static_cast<Fake*>(context);
    ++fake->applies;
    return fake->apply_ok;
}

static bool fake_reply(void* context, uint32_t operation, uint64_t sequence,
                       OD_RESIZE_ESCAPE* response) {
    Fake* fake = static_cast<Fake*>(context);
    ++fake->replies;
    fake->reply_operation = operation;
    fake->reply_sequence = sequence;
    if (!fake->reply_ok) return false;
    response->result = fake->reply_result;
    if (fake->bad_reply_size) response->size--;
    if (fake->bad_reply_sequence) response->sequence++;
    return true;
}

static display_resize::Backend backend(Fake* fake) {
    return {fake, fake_query, fake_test, fake_apply, fake_reply};
}

static const uint16_t display_name[] = {'D', 'I', 'S', 'P', 'L', 'A', 'Y', '1', 0};

static display_resize::Outcome poll(display_resize::State* state,
                                    display_resize::Backend* api,
                                    bool present = true,
                                    uint32_t luid_low = 1,
                                    uint32_t luid_high = 0) {
    return display_resize::poll(state, api, present, luid_low, luid_high, display_name);
}

static void successful_apply_waits_for_driver_without_reapplying() {
    Fake fake{};
    fake.queries[0] = pending(9, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.query_count = 2;
    fake.repeat_last = true;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(fake.tests == 1 && fake.applies == 1 && fake.replies == 0);
    assert(state.awaiting_driver && state.awaiting_sequence == 9);
    for (uint32_t i = 0; i < display_resize::confirmation_poll_limit; ++i) {
        assert(poll(&state, &api) == display_resize::Outcome::awaiting_driver);
    }
    assert(fake.applies == 1);
    assert(poll(&state, &api) == display_resize::Outcome::failed);
    assert(fake.applies == 1 && fake.reply_operation == OD_RESIZE_FAIL &&
           fake.reply_sequence == 9 && !state.awaiting_driver);
}

static void disappearance_clears_awaiting_request() {
    Fake fake{};
    fake.queries[0] = pending(22, 800, 600);
    fake.queries[1] = fake.queries[0];
    OD_RESIZE_ESCAPE none{};
    none.magic = OD_RESIZE_MAGIC;
    none.size = sizeof(none);
    none.version = OD_RESIZE_VERSION;
    none.operation = OD_RESIZE_QUERY;
    fake.queries[2] = none;
    fake.query_count = 3;
    auto api = backend(&fake);
    display_resize::State state{};
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(poll(&state, &api) == display_resize::Outcome::no_request);
    assert(!state.awaiting_driver && state.has_identity);
    assert(poll(&state, &api, false) == display_resize::Outcome::no_request);
    assert(!state.has_identity);
}

static void replacement_request_is_not_lost() {
    Fake fake{};
    fake.queries[0] = pending(30, 1024, 768);
    fake.queries[1] = pending(31, 1600, 900);
    fake.queries[2] = fake.queries[1];
    fake.query_count = 3;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::superseded);
    assert(fake.applies == 0 && fake.replies == 0);
    fake.query_index = 1;
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(fake.applies == 1 && state.awaiting_sequence == 31);
}

static void replacement_after_apply_is_processed() {
    Fake fake{};
    fake.queries[0] = pending(32, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.queries[2] = pending(33, 1600, 900);
    fake.queries[3] = fake.queries[2];
    fake.query_count = 4;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(fake.applies == 2 && state.awaiting_sequence == 33);
}

static void adapter_identity_change_reprocesses_same_request() {
    Fake fake{};
    fake.queries[0] = pending(34, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.queries[2] = fake.queries[0];
    fake.queries[3] = fake.queries[0];
    fake.query_count = 4;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(display_resize::poll(&state, &api, true, 2, 0, display_name) ==
           display_resize::Outcome::applied);
    assert(fake.applies == 2 && state.awaiting_sequence == 34 &&
           state.adapter_luid_low == 2);
}

static void malformed_and_out_of_range_queries_are_rejected() {
    Fake fake{};
    fake.queries[0] = pending(41, 1280, 720);
    fake.queries[0].magic = 0;
    fake.query_count = 1;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::error);
    assert(fake.tests == 0 && fake.applies == 0);

    fake = {};
    fake.queries[0] = pending(42, display_resize::max_width + 1, 720);
    fake.query_count = 1;
    api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::error);
    assert(fake.tests == 0);

    fake = {};
    fake.queries[0] = pending(43, 1280, display_resize::max_height + 1);
    fake.query_count = 1;
    api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::error);
    assert(fake.tests == 0);
}

static void unsupported_and_apply_error_are_reported_for_current_sequence() {
    Fake fake{};
    fake.queries[0] = pending(50, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.query_count = 2;
    fake.test_result = display_resize::TestModeResult::unsupported;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::unsupported);
    assert(fake.reply_operation == OD_RESIZE_UNSUPPORTED && fake.reply_sequence == 50);

    fake = {};
    fake.queries[0] = pending(52, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.query_count = 2;
    fake.test_result = display_resize::TestModeResult::error;
    api = backend(&fake);
    state.reset();
    assert(poll(&state, &api) == display_resize::Outcome::failed);
    assert(fake.reply_operation == OD_RESIZE_FAIL && fake.reply_sequence == 52);

    fake = {};
    fake.queries[0] = pending(51, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.queries[2] = fake.queries[0];
    fake.query_count = 3;
    fake.apply_ok = false;
    api = backend(&fake);
    state.reset();
    assert(poll(&state, &api) == display_resize::Outcome::failed);
    assert(fake.reply_operation == OD_RESIZE_FAIL && fake.reply_sequence == 51);
}

static void stale_reply_does_not_mark_the_replacement_handled() {
    Fake fake{};
    fake.queries[0] = pending(60, 1280, 720);
    fake.queries[1] = fake.queries[0];
    fake.query_count = 2;
    fake.test_result = display_resize::TestModeResult::unsupported;
    fake.reply_result = OD_RESIZE_RESULT_STALE;
    display_resize::State state{};
    auto api = backend(&fake);
    assert(poll(&state, &api) == display_resize::Outcome::superseded);
    assert(!state.awaiting_driver && fake.reply_operation == OD_RESIZE_UNSUPPORTED);

    fake.queries[2] = pending(61, 1920, 1080);
    fake.queries[3] = fake.queries[2];
    fake.query_index = 2;
    fake.query_count = 4;
    fake.test_result = display_resize::TestModeResult::supported;
    assert(poll(&state, &api) == display_resize::Outcome::applied);
    assert(state.awaiting_sequence == 61 && fake.applies == 1);
}

static void malformed_reply_is_not_accepted() {
    for (unsigned invalid_field = 0; invalid_field < 2; ++invalid_field) {
        Fake fake{};
        fake.queries[0] = pending(70 + invalid_field, 1280, 720);
        fake.queries[1] = fake.queries[0];
        fake.query_count = 2;
        fake.test_result = display_resize::TestModeResult::unsupported;
        fake.bad_reply_size = invalid_field == 0;
        fake.bad_reply_sequence = invalid_field == 1;
        display_resize::State state{};
        auto api = backend(&fake);
        assert(poll(&state, &api) == display_resize::Outcome::error);
        assert(!state.awaiting_driver && fake.reply_operation == OD_RESIZE_UNSUPPORTED);
    }
}

int main() {
    assert(display_resize::valid_dimensions(display_resize::max_width,
                                            display_resize::max_height));
    assert(!display_resize::valid_dimensions(0, 1));
    assert(!display_resize::valid_dimensions(1, 0));
    assert(!display_resize::valid_dimensions(display_resize::max_width + 1, 1));
    assert(!display_resize::valid_dimensions(1, display_resize::max_height + 1));
    successful_apply_waits_for_driver_without_reapplying();
    disappearance_clears_awaiting_request();
    replacement_request_is_not_lost();
    replacement_after_apply_is_processed();
    adapter_identity_change_reprocesses_same_request();
    malformed_and_out_of_range_queries_are_rejected();
    unsupported_and_apply_error_are_reported_for_current_sequence();
    stale_reply_does_not_mark_the_replacement_handled();
    malformed_reply_is_not_accepted();
}
