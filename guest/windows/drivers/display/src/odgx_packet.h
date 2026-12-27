#ifndef ODGX_PACKET_H
#define ODGX_PACKET_H

#include <stdint.h>

#define ODGX_PACKET_MAGIC_REQUEST 0x3151474fu
#define ODGX_PACKET_MAGIC_REPLY 0x3152474fu
#define ODGX_PACKET_VERSION 1u
#define ODGX_PACKET_MAX_PAYLOAD_BYTES 4096u

#define ODGX_PACKET_REQ_MAGIC 0u
#define ODGX_PACKET_REQ_VERSION 4u
#define ODGX_PACKET_REQ_TOTAL_BYTES 8u
#define ODGX_PACKET_REQ_CALL_ID 12u
#define ODGX_PACKET_REQ_OPERATION 16u
#define ODGX_PACKET_REQ_EPOCH 20u
#define ODGX_PACKET_REQ_OBJECT_EPOCH 24u
#define ODGX_PACKET_REQ_OBJECT_ID 28u
#define ODGX_PACKET_REQ_A_HANDLE_EPOCH 32u
#define ODGX_PACKET_REQ_A_HANDLE_ID 36u
#define ODGX_PACKET_REQ_B_HANDLE_EPOCH 40u
#define ODGX_PACKET_REQ_B_HANDLE_ID 44u
#define ODGX_PACKET_REQ_C_HANDLE_EPOCH 48u
#define ODGX_PACKET_REQ_C_HANDLE_ID 52u
#define ODGX_PACKET_REQ_A 56u
#define ODGX_PACKET_REQ_B 60u
#define ODGX_PACKET_REQ_C 64u
#define ODGX_PACKET_REQ_DATA_BYTES 68u

#define ODGX_PACKET_REPLY_MAGIC 0u
#define ODGX_PACKET_REPLY_VERSION 4u
#define ODGX_PACKET_REPLY_TOTAL_BYTES 8u
#define ODGX_PACKET_REPLY_CALL_ID 12u
#define ODGX_PACKET_REPLY_OPERATION 16u
#define ODGX_PACKET_REPLY_STATUS 20u
#define ODGX_PACKET_REPLY_RESULT_EPOCH 24u
#define ODGX_PACKET_REPLY_FENCE 28u
#define ODGX_PACKET_REPLY_HANDLE_EPOCH 32u
#define ODGX_PACKET_REPLY_HANDLE_ID 36u
#define ODGX_PACKET_REPLY_WIDTH 40u
#define ODGX_PACKET_REPLY_HEIGHT 44u
#define ODGX_PACKET_REPLY_STRIDE 48u
#define ODGX_PACKET_REPLY_DATA_BYTES 52u

static inline void OdGxPacketPutU32(uint8_t *packet, uint32_t offset,
                                    uint32_t value)
{
    packet[offset] = (uint8_t)value;
    packet[offset + 1u] = (uint8_t)(value >> 8);
    packet[offset + 2u] = (uint8_t)(value >> 16);
    packet[offset + 3u] = (uint8_t)(value >> 24);
}

static inline uint32_t OdGxPacketGetU32(const uint8_t *packet, uint32_t offset)
{
    return (uint32_t)packet[offset] |
           ((uint32_t)packet[offset + 1u] << 8) |
           ((uint32_t)packet[offset + 2u] << 16) |
           ((uint32_t)packet[offset + 3u] << 24);
}

#endif
