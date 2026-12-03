#include "../agent/src/clipboard_pipe_v1.hpp"

#include <cassert>
#include <cstdint>
#include <vector>

using namespace clipboard_pipe_v1;

int main() {
    const std::vector<std::uint8_t> text{'a', '\n', 0xf0, 0x9f, 0x98, 0x80};
    Record request{Type::set, 1, 7, 0, text};
    auto b = encode(request, Side::service);
    auto d = decode(b, Side::service);
    assert(d.outcome == Outcome::valid && d.record.seq == 1 && d.record.generation == 7 && d.record.text.size() == text.size());
    assert(decode(b, Side::bridge).outcome == Outcome::disconnect);
    for (std::size_t n = 0; n < b.size(); ++n) assert(decode(std::span(b).first(n), Side::service).outcome == Outcome::disconnect);
    auto bad = b; bad.push_back(0); assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[0] = 0; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[4] = 2; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[6] = 7; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[8] = 0; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[16] = 0; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[20] = 0xff; bad[21] = 0xff; assert(decode(bad, Side::service).outcome == Outcome::disconnect);
    bad = b; bad[24] = 0; assert(decode(bad, Side::service).outcome == Outcome::invalid_text);
    bad = b; bad[24] = '\r'; assert(decode(bad, Side::service).outcome == Outcome::invalid_text);
    bad = b; bad[26] = 0xed; bad[27] = 0xa0; bad[28] = 0x80; assert(decode(bad, Side::service).outcome == Outcome::invalid_text);
    bad = b; bad[26] = 0xc0; assert(decode(bad, Side::service).outcome == Outcome::invalid_text);
    std::vector<std::uint8_t> maximum(max_text, 'x'); request.text = maximum;
    b = encode(request, Side::service); assert(b.size() == max_record && decode(b, Side::service).outcome == Outcome::valid);
    maximum.push_back('x'); request.text = maximum; assert(encode(request, Side::service).empty());
    b.push_back('x'); b[12] = 0x69; b[13] = 0xea; b[20] = 0x61; b[21] = 0xea;
    assert(decode(b, Side::service).outcome == Outcome::disconnect);
    Record ack{Type::set_ack, 1, 7, 4, {}};
    b = encode(ack, Side::bridge); assert(decode(b, Side::bridge).outcome == Outcome::valid);
    bad = b; bad[20] = 5; assert(decode(bad, Side::bridge).outcome == Outcome::disconnect);
    bad = b; bad[22] = 1; assert(decode(bad, Side::bridge).outcome == Outcome::disconnect);
    Session s;
    Record ready{Type::ready, 1, 0, 0, {}};
    Record ready_ack{Type::ready_ack, 1, 0, 0, {}};
    request.text = text;
    assert(!s.observe(request, Side::service));
    assert(s.observe(ready, Side::bridge)); assert(!s.observe(ready, Side::bridge));
    assert(!s.observe(request, Side::service)); assert(s.observe(ready_ack, Side::service));
    assert(!s.observe(ready_ack, Side::service)); assert(s.observe(request, Side::service));
    assert(!s.observe(request, Side::service));
    Record changed{Type::changed, 2, 8, 0, text};
    assert(s.observe(changed, Side::bridge));
    Record wrong = ack; wrong.generation = 8; assert(!s.observe(wrong, Side::bridge));
    wrong = ack; wrong.seq = 2; assert(!s.observe(wrong, Side::bridge));
    assert(s.observe(ack, Side::bridge)); assert(!s.observe(ack, Side::bridge));
    Record changed_ack{Type::changed_ack, 2, 8, 0, {}};
    assert(s.observe(changed_ack, Side::service));
    request.seq = 3; assert(!s.observe(request, Side::service));
    request.seq = 2; assert(s.observe(request, Side::service));
}
