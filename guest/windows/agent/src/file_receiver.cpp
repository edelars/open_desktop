#include "file_receiver.hpp"

#include "odag_v1.hpp"

#include <algorithm>
#include <new>
#include <utility>

namespace od::agent {
namespace {

constexpr std::uint16_t kInvalidPayload = 3;
constexpr std::uint16_t kUnsupportedType = 2;

std::uint16_t read_u16(const std::uint8_t* p) {
  return static_cast<std::uint16_t>(p[0]) |
         (static_cast<std::uint16_t>(p[1]) << 8);
}

std::uint32_t read_u32(const std::uint8_t* p) {
  return static_cast<std::uint32_t>(p[0]) |
         (static_cast<std::uint32_t>(p[1]) << 8) |
         (static_cast<std::uint32_t>(p[2]) << 16) |
         (static_cast<std::uint32_t>(p[3]) << 24);
}

std::uint64_t read_u64(const std::uint8_t* p) {
  return static_cast<std::uint64_t>(read_u32(p)) |
         (static_cast<std::uint64_t>(read_u32(p + 4)) << 32);
}

void write_u16(std::uint8_t* p, std::uint16_t value) {
  p[0] = static_cast<std::uint8_t>(value);
  p[1] = static_cast<std::uint8_t>(value >> 8);
}

void write_u32(std::uint8_t* p, std::uint32_t value) {
  for (unsigned i = 0; i < 4; ++i) {
    p[i] = static_cast<std::uint8_t>(value >> (i * 8));
  }
}

void write_u64(std::uint8_t* p, std::uint64_t value) {
  write_u32(p, static_cast<std::uint32_t>(value));
  write_u32(p + 4, static_cast<std::uint32_t>(value >> 32));
}

bool decode_utf8(std::string_view text, std::vector<std::uint32_t>& points) {
  points.clear();
  for (std::size_t i = 0; i < text.size();) {
    const auto first = static_cast<std::uint8_t>(text[i]);
    std::uint32_t point{};
    std::size_t count{};
    if (first <= 0x7F) {
      point = first;
      count = 1;
    } else if (first >= 0xC2 && first <= 0xDF) {
      point = first & 0x1F;
      count = 2;
    } else if (first >= 0xE0 && first <= 0xEF) {
      point = first & 0x0F;
      count = 3;
    } else if (first >= 0xF0 && first <= 0xF4) {
      point = first & 0x07;
      count = 4;
    } else {
      return false;
    }
    if (count > text.size() - i) return false;
    for (std::size_t j = 1; j < count; ++j) {
      const auto next = static_cast<std::uint8_t>(text[i + j]);
      if ((next & 0xC0) != 0x80) return false;
      point = (point << 6) | (next & 0x3F);
    }
    if ((count == 2 && point < 0x80) ||
        (count == 3 && point < 0x800) ||
        (count == 4 && point < 0x10000) || point > 0x10FFFF ||
        (point >= 0xD800 && point <= 0xDFFF)) {
      return false;
    }
    // The E0/ED/F0/F4 range restrictions are covered by the scalar and
    // overlong checks above, but checking continuation-specific edges makes
    // the decoder's accepted UTF-8 subset explicit.
    if ((first == 0xE0 && static_cast<std::uint8_t>(text[i + 1]) < 0xA0) ||
        (first == 0xED && static_cast<std::uint8_t>(text[i + 1]) >= 0xA0) ||
        (first == 0xF0 && static_cast<std::uint8_t>(text[i + 1]) < 0x90) ||
        (first == 0xF4 && static_cast<std::uint8_t>(text[i + 1]) >= 0x90)) {
      return false;
    }
    points.push_back(point);
    i += count;
  }
  return true;
}

bool valid_filename(std::string_view name) {
  if (name.empty() || name.size() > 255 || name == "." || name == ".." ||
      name.back() == '.' || name.back() == ' ') {
    return false;
  }
  std::vector<std::uint32_t> points;
  if (!decode_utf8(name, points)) return false;
  for (const auto point : points) {
    if (point <= 0x1F || point == 0x7F || point == '/' || point == '\\' ||
        point == ':' || point == '<' || point == '>' || point == '"' ||
        point == '|' || point == '?' || point == '*') {
      return false;
    }
  }
  return true;
}

}  // namespace

FileReceiver::FileReceiver(FileSink& sink, FileReceiverConfig config)
    : sink_(sink), config_(config) {
  const auto local = std::min<std::uint32_t>(config_.local_max_payload, 61'440);
  const auto peer = std::min<std::uint32_t>(config_.peer_max_payload, 61'440);
  const auto minimum = std::min(local, peer);
  max_chunk_payload_ = minimum > 20 ? minimum - 20 : 0;
}

FileReceiver::~FileReceiver() { abort(); }

void FileReceiver::abort() noexcept {
  if (active_) sink_.remove(temporary_key_);
  discard_active();
}

void FileReceiver::reset() noexcept {
  abort();
  for (auto& cached : cache_) cached = {};
  request_transfer_activity_id_ = 0;
}

std::optional<FileMessage> FileReceiver::receive(
    std::uint16_t type, std::uint32_t seq,
    std::span<const std::uint8_t> payload, std::uint64_t now_ns) {
  if (seq == 0) return make_error(seq, type, 0);
  std::size_t cache_index{};
  switch (type) {
    case kFileOffer: cache_index = 0; break;
    case kFileChunk: cache_index = 1; break;
    case kFileDone: cache_index = 2; break;
    case kFileCancel: cache_index = 3; break;
    default: {
      FileMessage response{kError, seq, std::vector<std::uint8_t>(8)};
      write_u16(response.payload.data(), kUnsupportedType);
      write_u16(response.payload.data() + 2, type);
      return response;
    }
  }
  auto& cached = cache_[cache_index];
  if (cached.valid && cached.seq == seq) {
    if (cached.refresh_transfer_id != 0 && active_ &&
        cached.refresh_transfer_id == transfer_id_) {
      last_activity_ns_ = now_ns;
    }
    return cached.response;
  }

  request_transfer_activity_id_ = 0;
  std::optional<FileMessage> response;
  switch (type) {
    case kFileOffer: response = offer(seq, payload, now_ns); break;
    case kFileChunk: response = chunk(seq, payload, now_ns); break;
    case kFileDone: response = done(seq, payload, now_ns); break;
    case kFileCancel: response = cancel(seq, payload, now_ns); break;
    default: break;
  }
  cached.valid = true;
  cached.seq = seq;
  cached.refresh_transfer_id = request_transfer_activity_id_;
  cached.response = response;
  return response;
}

FileMessage FileReceiver::make_error(std::uint32_t seq,
                                     std::uint16_t offending_type,
                                     std::uint32_t detail) const {
  FileMessage message{kError, seq, std::vector<std::uint8_t>(8)};
  write_u16(message.payload.data(), kInvalidPayload);
  write_u16(message.payload.data() + 2, offending_type);
  write_u32(message.payload.data() + 4, detail);
  return message;
}

FileMessage FileReceiver::make_offer_reply(std::uint32_t seq,
                                           std::uint64_t transfer_id,
                                           std::uint16_t status,
                                           std::uint32_t chunk_size) const {
  FileMessage message{kFileOfferReply, seq, std::vector<std::uint8_t>(16)};
  write_u64(message.payload.data(), transfer_id);
  write_u16(message.payload.data() + 8, status);
  write_u32(message.payload.data() + 12, chunk_size);
  return message;
}

FileMessage FileReceiver::make_chunk_ack(std::uint32_t seq,
                                         std::uint64_t transfer_id,
                                         std::uint64_t next_offset,
                                         std::uint16_t status) const {
  FileMessage message{kFileChunkAck, seq, std::vector<std::uint8_t>(24)};
  write_u64(message.payload.data(), transfer_id);
  write_u64(message.payload.data() + 8, next_offset);
  write_u16(message.payload.data() + 16, status);
  return message;
}

FileMessage FileReceiver::make_result(std::uint32_t seq,
                                      std::uint64_t transfer_id,
                                      std::uint16_t status,
                                      std::string_view final_name) const {
  FileMessage message{kFileResult, seq,
                      std::vector<std::uint8_t>(16 + final_name.size())};
  write_u64(message.payload.data(), transfer_id);
  write_u16(message.payload.data() + 8, status);
  write_u16(message.payload.data() + 10,
            static_cast<std::uint16_t>(final_name.size()));
  std::copy(final_name.begin(), final_name.end(), message.payload.begin() + 16);
  return message;
}

std::optional<std::string> FileReceiver::select_name(
    std::string_view requested) const {
  if (!sink_.exists(requested)) return std::string(requested);
  const auto dot = requested.find_last_of('.');
  const auto split = dot != std::string_view::npos && dot != 0
                         ? dot
                         : requested.size();
  const auto stem = requested.substr(0, split);
  const auto extension = requested.substr(split);
  for (unsigned suffix = 1; suffix <= 999; ++suffix) {
    auto candidate = std::string(stem) + " (" + std::to_string(suffix) + ")" +
                     std::string(extension);
    if (candidate.size() <= 255 && !sink_.exists(candidate)) return candidate;
  }
  return std::nullopt;
}

std::optional<FileMessage> FileReceiver::offer(
    std::uint32_t seq, std::span<const std::uint8_t> payload,
    std::uint64_t now_ns) {
  if (payload.size() < 24) return make_error(seq, kFileOffer, 0);
  const auto id = read_u64(payload.data());
  const auto size = read_u64(payload.data() + 8);
  const auto requested_chunk = read_u32(payload.data() + 16);
  const auto name_size = read_u16(payload.data() + 20);
  if (id == 0) return make_error(seq, kFileOffer, 0);
  if (read_u16(payload.data() + 22) != 0) {
    return make_error(seq, kFileOffer, 22);
  }
  if (payload.size() != 24u + name_size) {
    return make_error(seq, kFileOffer, 20);
  }
  if (name_size == 0 || name_size > 255) {
    return make_offer_reply(seq, id, 3, 0);
  }
  const std::string requested(reinterpret_cast<const char*>(payload.data() + 24),
                              name_size);
  if (!valid_filename(requested)) return make_offer_reply(seq, id, 3, 0);
  if (requested_chunk == 0 || requested_chunk > kMaxChunkSize ||
      max_chunk_payload_ == 0 || requested_chunk > max_chunk_payload_) {
    return make_error(seq, kFileOffer, 16);
  }
  if (size > kMaxFileSize) return make_offer_reply(seq, id, 2, 0);
  if (!config_.enabled) return make_offer_reply(seq, id, 1, 0);
  if (active_) return make_offer_reply(seq, id, 5, 0);

  const auto selected = select_name(requested);
  if (!selected) return make_offer_reply(seq, id, 6, 0);
  auto temporary = "odag-" + std::to_string(id) + ".tmp";
  std::vector<std::uint8_t> crc_content;
  try {
    crc_content.reserve(static_cast<std::size_t>(size));
  } catch (const std::bad_alloc&) {
    return make_offer_reply(seq, id, 6, 0);
  }
  const auto begin_result = sink_.begin(temporary);
  if (begin_result != FileSink::BeginResult::ok) {
    return make_offer_reply(seq, id,
                            begin_result == FileSink::BeginResult::no_space ? 4
                                                                            : 6,
                            0);
  }
  active_ = true;
  transfer_id_ = id;
  total_size_ = size;
  next_offset_ = 0;
  chunk_size_ = requested_chunk;
  temporary_key_ = std::move(temporary);
  final_name_ = *selected;
  last_activity_ns_ = now_ns;
  content_for_crc_ = std::move(crc_content);
  request_transfer_activity_id_ = id;
  return make_offer_reply(seq, id, 0, requested_chunk);
}

std::optional<FileMessage> FileReceiver::chunk(
    std::uint32_t seq, std::span<const std::uint8_t> payload,
    std::uint64_t now_ns) {
  if (payload.size() < 20) return make_error(seq, kFileChunk, 0);
  const auto id = read_u64(payload.data());
  const auto offset = read_u64(payload.data() + 8);
  const auto length = read_u32(payload.data() + 16);
  if (id == 0) return make_error(seq, kFileChunk, 0);
  if (length == 0 || length > kMaxChunkSize ||
      payload.size() != 20u + static_cast<std::size_t>(length)) {
    return make_error(seq, kFileChunk, 16);
  }
  if (!active_ || id != transfer_id_) {
    return make_chunk_ack(seq, id, 0, 3);
  }
  if (length > chunk_size_) return make_error(seq, kFileChunk, 16);
  request_transfer_activity_id_ = id;
  last_activity_ns_ = now_ns;
  // Validate by subtraction before forming the checked end offset.
  if (offset != next_offset_ || offset > total_size_ ||
      length > total_size_ - offset) {
    return make_chunk_ack(seq, id, next_offset_, 1);
  }
  const auto data = payload.subspan(20, length);
  if (!sink_.append(temporary_key_, data)) {
    const auto expected_offset = next_offset_;
    if (!sink_.truncate(temporary_key_, expected_offset)) {
      sink_.remove(temporary_key_);
      discard_active();
    }
    return make_chunk_ack(seq, id, expected_offset, 2);
  }
  content_for_crc_.insert(content_for_crc_.end(), data.begin(), data.end());
  next_offset_ += length;  // bounded by total_size_ <= 16 MiB above
  return make_chunk_ack(seq, id, next_offset_, 0);
}

std::optional<FileMessage> FileReceiver::done(
    std::uint32_t seq, std::span<const std::uint8_t> payload,
    std::uint64_t now_ns) {
  if (payload.size() != 24) return make_error(seq, kFileDone, 0);
  const auto id = read_u64(payload.data());
  const auto size = read_u64(payload.data() + 8);
  const auto expected_crc = read_u32(payload.data() + 16);
  if (id == 0) return make_error(seq, kFileDone, 0);
  if (read_u32(payload.data() + 20) != 0) {
    return make_error(seq, kFileDone, 20);
  }
  if (!active_ || id != transfer_id_) return make_result(seq, id, 5);
  last_activity_ns_ = now_ns;
  if (size != total_size_ || next_offset_ != total_size_) {
    sink_.remove(temporary_key_);
    auto result = make_result(seq, id, 2);
    discard_active();
    return result;
  }
  if (odag_v1::crc32(content_for_crc_) != expected_crc) {
    sink_.remove(temporary_key_);
    auto result = make_result(seq, id, 1);
    discard_active();
    return result;
  }
  const auto final_name = final_name_;
  if (!sink_.commit(temporary_key_, final_name)) {
    sink_.remove(temporary_key_);
    auto result = make_result(seq, id, 3);
    discard_active();
    return result;
  }
  auto result = make_result(seq, id, 0, final_name);
  discard_active();
  return result;
}

std::optional<FileMessage> FileReceiver::cancel(
    std::uint32_t seq, std::span<const std::uint8_t> payload,
    std::uint64_t /*now_ns*/) {
  if (payload.size() != 16) return make_error(seq, kFileCancel, 0);
  const auto id = read_u64(payload.data());
  const auto reason = read_u16(payload.data() + 8);
  if (id == 0) return make_error(seq, kFileCancel, 0);
  if (reason < 1 || reason > 3) return make_error(seq, kFileCancel, 8);
  for (std::size_t i = 10; i < payload.size(); ++i) {
    if (payload[i] != 0) return make_error(seq, kFileCancel,
                                           static_cast<std::uint32_t>(i));
  }
  if (!active_ || id != transfer_id_) return std::nullopt;
  sink_.remove(temporary_key_);
  auto response = make_result(seq, id, 4);
  discard_active();
  return response;
}

bool FileReceiver::expire(std::uint64_t now_ns) noexcept {
  if (!active_ || now_ns < last_activity_ns_ ||
      now_ns - last_activity_ns_ < kTransferTimeoutNs) {
    return false;
  }
  abort();
  return true;
}

void FileReceiver::discard_active() noexcept {
  active_ = false;
  transfer_id_ = 0;
  total_size_ = 0;
  next_offset_ = 0;
  chunk_size_ = 0;
  temporary_key_.clear();
  final_name_.clear();
  last_activity_ns_ = 0;
  content_for_crc_.clear();
  std::vector<std::uint8_t>().swap(content_for_crc_);
}

}  // namespace od::agent
