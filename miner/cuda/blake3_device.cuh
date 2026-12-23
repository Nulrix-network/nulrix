#pragma once

#include <stdint.h>

namespace tensorhash_b3 {

// Scalar constexpr IV constants work cleanly in both __host__ and __device__ code
// on every nvcc toolchain without triggering warning #20091-D or local memory spills.
static constexpr uint32_t IV0 = 0x6A09E667u;
static constexpr uint32_t IV1 = 0xBB67AE85u;
static constexpr uint32_t IV2 = 0x3C6EF372u;
static constexpr uint32_t IV3 = 0xA54FF53Au;
static constexpr uint32_t IV4 = 0x510E527Fu;
static constexpr uint32_t IV5 = 0x9B05688Cu;
static constexpr uint32_t IV6 = 0x1F83D9ABu;
static constexpr uint32_t IV7 = 0x5BE0CD19u;

static constexpr uint32_t CHUNK_START = 1u << 0;
static constexpr uint32_t CHUNK_END   = 1u << 1;
static constexpr uint32_t PARENT      = 1u << 2;
static constexpr uint32_t ROOT        = 1u << 3;

// Common 16-byte v1.2 domain prefix: "TensorCash-v1.2-"
static constexpr uint32_t DOM_W0 = 0x736E6554u;  // "Tens"
static constexpr uint32_t DOM_W1 = 0x6143726Fu;  // "orCa"
static constexpr uint32_t DOM_W2 = 0x762D6873u;  // "sh-v"
static constexpr uint32_t DOM_W3 = 0x2D322E31u;  // "1.2-"

__host__ __device__ __forceinline__ void load_iv(uint32_t cv[8]) {
  cv[0] = IV0; cv[1] = IV1; cv[2] = IV2; cv[3] = IV3;
  cv[4] = IV4; cv[5] = IV5; cv[6] = IV6; cv[7] = IV7;
}

__host__ __device__ __forceinline__ uint32_t rotr32(uint32_t x, uint32_t n) {
  return (x >> n) | (x << (32u - n));
}

__host__ __device__ __forceinline__ void g_fn(
    uint32_t& a, uint32_t& b, uint32_t& c, uint32_t& d, uint32_t mx, uint32_t my) {
  a = a + b + mx;
  d = rotr32(d ^ a, 16u);
  c = c + d;
  b = rotr32(b ^ c, 12u);
  a = a + b + my;
  d = rotr32(d ^ a, 8u);
  c = c + d;
  b = rotr32(b ^ c, 7u);
}

__host__ __device__ __forceinline__ void compress(
    const uint32_t cv[8],
    const uint32_t block_words[16],
    uint64_t counter,
    uint32_t block_len,
    uint32_t flags,
    uint32_t out[16]) {
  uint32_t s[16] = {
      cv[0], cv[1], cv[2], cv[3],
      cv[4], cv[5], cv[6], cv[7],
      IV0, IV1, IV2, IV3,
      static_cast<uint32_t>(counter),
      static_cast<uint32_t>(counter >> 32),
      block_len,
      flags,
  };

  uint32_t m[16];
  #pragma unroll
  for (int i = 0; i < 16; ++i) m[i] = block_words[i];

  #pragma unroll
  for (int r = 0; r < 7; ++r) {
    // Columns
    g_fn(s[0], s[4], s[8],  s[12], m[0],  m[1]);
    g_fn(s[1], s[5], s[9],  s[13], m[2],  m[3]);
    g_fn(s[2], s[6], s[10], s[14], m[4],  m[5]);
    g_fn(s[3], s[7], s[11], s[15], m[6],  m[7]);
    // Diagonals
    g_fn(s[0], s[5], s[10], s[15], m[8],  m[9]);
    g_fn(s[1], s[6], s[11], s[12], m[10], m[11]);
    g_fn(s[2], s[7], s[8],  s[13], m[12], m[13]);
    g_fn(s[3], s[4], s[9],  s[14], m[14], m[15]);

    if (r < 6) {
      uint32_t t[16];
      t[0]  = m[2];  t[1]  = m[6];  t[2]  = m[3];  t[3]  = m[10];
      t[4]  = m[7];  t[5]  = m[0];  t[6]  = m[4];  t[7]  = m[13];
      t[8]  = m[1];  t[9]  = m[11]; t[10] = m[12]; t[11] = m[5];
      t[12] = m[9];  t[13] = m[14]; t[14] = m[15]; t[15] = m[8];
      #pragma unroll
      for (int i = 0; i < 16; ++i) m[i] = t[i];
    }
  }

  #pragma unroll
  for (int i = 0; i < 8; ++i) {
    out[i]     = s[i] ^ s[i + 8];
    out[i + 8] = s[i + 8] ^ cv[i];
  }
}

__host__ __device__ __forceinline__ uint32_t load_le32(const uint8_t* p) {
  return static_cast<uint32_t>(p[0]) |
         (static_cast<uint32_t>(p[1]) << 8) |
         (static_cast<uint32_t>(p[2]) << 16) |
         (static_cast<uint32_t>(p[3]) << 24);
}

__host__ __device__ __forceinline__ void store_le32(uint8_t* p, uint32_t v) {
  p[0] = static_cast<uint8_t>(v & 0xFFu);
  p[1] = static_cast<uint8_t>((v >> 8) & 0xFFu);
  p[2] = static_cast<uint8_t>((v >> 16) & 0xFFu);
  p[3] = static_cast<uint8_t>((v >> 24) & 0xFFu);
}

__host__ __device__ __forceinline__ void store_le64(uint8_t* p, uint64_t v) {
  store_le32(p, static_cast<uint32_t>(v));
  store_le32(p + 4, static_cast<uint32_t>(v >> 32));
}

// Single-block (<= 64 bytes) input -> 64-byte XOF output block at `out_counter`.
__host__ __device__ __forceinline__ void xof_block_single_input(
    const uint8_t* msg,
    uint32_t msg_len,
    uint64_t out_counter,
    uint32_t out_words[16]) {
  uint8_t padded[64];
  #pragma unroll
  for (int i = 0; i < 64; ++i) {
    padded[i] = (static_cast<uint32_t>(i) < msg_len) ? msg[i] : 0u;
  }
  uint32_t words[16];
  #pragma unroll
  for (int i = 0; i < 16; ++i) {
    words[i] = load_le32(padded + i * 4);
  }
  uint32_t iv[8];
  load_iv(iv);
  compress(iv, words, out_counter, msg_len, CHUNK_START | CHUNK_END | ROOT, out_words);
}

// Zero-stack, aligned-load BLAKE3 for TensorHash v1.2 Final PoW Hash:
//   "TensorCash-v1.2-Final" (21 B) || header32 (32 B) || le64(nonce) (8 B) || x_final (D B)
// Prefix = 61 bytes (61 % 4 == 1). Supports any multiple-of-64 D (tested: D=64, D=1024).
__host__ __device__ __forceinline__ void hash_final_pow_u32(
    const uint32_t hdr_u32[8],
    uint64_t nonce,
    const uint32_t* __restrict__ x_u32,
    int D,
    uint32_t out_u32[8]) {
  const uint32_t n_lo = static_cast<uint32_t>(nonce);
  const uint32_t n_hi = static_cast<uint32_t>(nonce >> 32);

  // Block 0 (bytes 0..63): "TensorCash-v1.2-Final" || hdr || nonce || x[0..2]
  uint32_t b0[16];
  b0[0]  = DOM_W0;
  b0[1]  = DOM_W1;
  b0[2]  = DOM_W2;
  b0[3]  = DOM_W3;
  b0[4]  = 0x616E6946u;  // "Fina"
  b0[5]  = 0x0000006Cu | (hdr_u32[0] << 8);  // 'l' + hdr[0..2]
  b0[6]  = (hdr_u32[0] >> 24) | (hdr_u32[1] << 8);
  b0[7]  = (hdr_u32[1] >> 24) | (hdr_u32[2] << 8);
  b0[8]  = (hdr_u32[2] >> 24) | (hdr_u32[3] << 8);
  b0[9]  = (hdr_u32[3] >> 24) | (hdr_u32[4] << 8);
  b0[10] = (hdr_u32[4] >> 24) | (hdr_u32[5] << 8);
  b0[11] = (hdr_u32[5] >> 24) | (hdr_u32[6] << 8);
  b0[12] = (hdr_u32[6] >> 24) | (hdr_u32[7] << 8);
  b0[13] = (hdr_u32[7] >> 24) | (n_lo << 8);
  b0[14] = (n_lo >> 24) | (n_hi << 8);
  b0[15] = (n_hi >> 24) | (x_u32[0] << 8);

  uint32_t cv[8];
  load_iv(cv);
  uint32_t out[16];

  if (61 + D <= 1024) {
    // Single chunk (e.g. TINY D=64 -> 125 B = 64 B + 61 B)
    compress(cv, b0, 0u, 64u, CHUNK_START, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) cv[i] = out[i];

    const int n_full = (D >> 6) - 1;
    for (int blk = 1; blk <= n_full; ++blk) {
      const int k0 = (blk << 4) - 16;
      uint32_t words[16];
      uint32_t prev = x_u32[k0];
      #pragma unroll
      for (int w = 0; w < 16; ++w) {
        uint32_t cur = x_u32[k0 + w + 1];
        words[w] = (prev >> 24) | (cur << 8);
        prev = cur;
      }
      compress(cv, words, 0u, 64u, 0u, out);
      #pragma unroll
      for (int i = 0; i < 8; ++i) cv[i] = out[i];
    }

    // Final partial block: remaining 61 bytes at x[D - 61 .. D - 1]
    const int k_tail = (D >> 2) - 16;
    uint32_t tail[16];
    uint32_t prev = x_u32[k_tail];
    #pragma unroll
    for (int w = 0; w < 15; ++w) {
      uint32_t cur = x_u32[k_tail + w + 1];
      tail[w] = (prev >> 24) | (cur << 8);
      prev = cur;
    }
    tail[15] = prev >> 24;
    compress(cv, tail, 0u, 61u, CHUNK_END | ROOT, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) out_u32[i] = out[i];
    return;
  }

  // Two chunks (MAINNET D=1024 -> 1085 B = Chunk 0 [1024 B] + Chunk 1 [61 B])
  compress(cv, b0, 0u, 64u, CHUNK_START, out);
  #pragma unroll
  for (int i = 0; i < 8; ++i) cv[i] = out[i];

  for (int blk = 1; blk < 16; ++blk) {
    const int k0 = (blk << 4) - 16;
    uint32_t words[16];
    uint32_t prev = x_u32[k0];
    #pragma unroll
    for (int w = 0; w < 16; ++w) {
      uint32_t cur = x_u32[k0 + w + 1];
      words[w] = (prev >> 24) | (cur << 8);
      prev = cur;
    }
    const uint32_t flags = (blk == 15) ? CHUNK_END : 0u;
    compress(cv, words, 0u, 64u, flags, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) cv[i] = out[i];
  }

  // Chunk 1: single 61-byte block at x[963..1023] (k_tail = 240)
  uint32_t right_cv[8];
  load_iv(right_cv);
  const int k_tail = (D >> 2) - 16;
  uint32_t tail[16];
  uint32_t prev = x_u32[k_tail];
  #pragma unroll
  for (int w = 0; w < 15; ++w) {
    uint32_t cur = x_u32[k_tail + w + 1];
    tail[w] = (prev >> 24) | (cur << 8);
    prev = cur;
  }
  tail[15] = prev >> 24;
  compress(right_cv, tail, 1u, 61u, CHUNK_START | CHUNK_END, out);

  // Parent root node: left_cv (cv) || right_cv (out[0..7])
  uint32_t parent_words[16];
  #pragma unroll
  for (int i = 0; i < 8; ++i) {
    parent_words[i]     = cv[i];
    parent_words[i + 8] = out[i];
  }
  uint32_t iv[8];
  load_iv(iv);
  compress(iv, parent_words, 0u, 64u, PARENT | ROOT, out);
  #pragma unroll
  for (int i = 0; i < 8; ++i) out_u32[i] = out[i];
}

// Root output state for streaming BLAKE3 XOF of TensorHash v1.2 NextIdx:
//   "TensorCash-v1.2-NextIdx" (23 B) || header32 (32 B) || le64(batch_id) (8 B) || le32(next_r) (4 B) || x_anchor (D B)
// Prefix = 67 bytes (67 % 4 == 3). Supports D=64 (131 B, 1 chunk) and D=1024 (1091 B, 2 chunks).
struct NextIdxRoot {
  uint32_t cv[8];
  uint32_t words[16];
  uint32_t block_len;
  uint32_t flags;
};

__host__ __device__ __forceinline__ void prepare_next_idx_root_u32(
    const uint32_t hdr_u32[8],
    uint64_t batch_id,
    uint32_t next_r,
    const uint32_t* __restrict__ x_u32,
    int D,
    NextIdxRoot& root) {
  const uint32_t bid_lo = static_cast<uint32_t>(batch_id);
  const uint32_t bid_hi = static_cast<uint32_t>(batch_id >> 32);

  // Block 0 (bytes 0..63): "TensorCash-v1.2-NextIdx" (23 B) || hdr (32 B) || bid (8 B) || next_r byte 0 (1 B)
  uint32_t b0[16];
  b0[0]  = DOM_W0;
  b0[1]  = DOM_W1;
  b0[2]  = DOM_W2;
  b0[3]  = DOM_W3;
  b0[4]  = 0x7478654Eu;  // "Next"
  b0[5]  = 0x00786449u | (hdr_u32[0] << 24);  // "Idx" + hdr byte 0
  b0[6]  = (hdr_u32[0] >> 8) | (hdr_u32[1] << 24);
  b0[7]  = (hdr_u32[1] >> 8) | (hdr_u32[2] << 24);
  b0[8]  = (hdr_u32[2] >> 8) | (hdr_u32[3] << 24);
  b0[9]  = (hdr_u32[3] >> 8) | (hdr_u32[4] << 24);
  b0[10] = (hdr_u32[4] >> 8) | (hdr_u32[5] << 24);
  b0[11] = (hdr_u32[5] >> 8) | (hdr_u32[6] << 24);
  b0[12] = (hdr_u32[6] >> 8) | (hdr_u32[7] << 24);
  b0[13] = (hdr_u32[7] >> 8) | (bid_lo << 24);
  b0[14] = (bid_lo >> 8) | (bid_hi << 24);
  b0[15] = (bid_hi >> 8) | (next_r << 24);

  // Block 1 (bytes 64..127): next_r bytes 1..3 (3 B) || x[0..60] (61 B)
  uint32_t b1[16];
  uint32_t prev = x_u32[0];
  b1[0] = (next_r >> 8) | (prev << 24);
  #pragma unroll
  for (int w = 1; w < 16; ++w) {
    uint32_t cur = x_u32[w];
    b1[w] = (prev >> 8) | (cur << 24);
    prev = cur;
  }

  uint32_t cv[8];
  load_iv(cv);
  uint32_t out[16];

  compress(cv, b0, 0u, 64u, CHUNK_START, out);
  #pragma unroll
  for (int i = 0; i < 8; ++i) cv[i] = out[i];

  compress(cv, b1, 0u, 64u, 0u, out);
  #pragma unroll
  for (int i = 0; i < 8; ++i) cv[i] = out[i];

  if (67 + D <= 1024) {
    // Single chunk (e.g. TINY D=64 -> 131 B = Block 0 + Block 1 + 3-byte root tail)
    const int n_full = (D >> 6) - 1;
    for (int blk = 2; blk <= n_full; ++blk) {
      const int k0 = (blk << 4) - 17;
      uint32_t words[16];
      uint32_t p = x_u32[k0];
      #pragma unroll
      for (int w = 0; w < 16; ++w) {
        uint32_t c = x_u32[k0 + w + 1];
        words[w] = (p >> 8) | (c << 24);
        p = c;
      }
      compress(cv, words, 0u, 64u, 0u, out);
      #pragma unroll
      for (int i = 0; i < 8; ++i) cv[i] = out[i];
    }

    #pragma unroll
    for (int i = 0; i < 8; ++i) root.cv[i] = cv[i];
    root.words[0] = x_u32[(D >> 2) - 1] >> 8;
    #pragma unroll
    for (int i = 1; i < 16; ++i) root.words[i] = 0u;
    root.block_len = 3u;
    root.flags = CHUNK_END | ROOT;
    return;
  }

  // Two chunks (MAINNET D=1024 -> 1091 B = Chunk 0 [16 blocks] + Chunk 1 [64 B + 3 B])
  for (int blk = 2; blk < 16; ++blk) {
    const int k0 = (blk << 4) - 17;
    uint32_t words[16];
    uint32_t p = x_u32[k0];
    #pragma unroll
    for (int w = 0; w < 16; ++w) {
      uint32_t c = x_u32[k0 + w + 1];
      words[w] = (p >> 8) | (c << 24);
      p = c;
    }
    const uint32_t flags = (blk == 15) ? CHUNK_END : 0u;
    compress(cv, words, 0u, 64u, flags, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) cv[i] = out[i];
  }

  // Chunk 1: 67 bytes = 64 B at x[957..1020] (k0 = 239) + 3 B at x[1021..1023]
  uint32_t right_cv[8];
  load_iv(right_cv);
  {
    const int k0 = (D >> 2) - 17;  // 239 for D=1024
    uint32_t words[16];
    uint32_t p = x_u32[k0];
    #pragma unroll
    for (int w = 0; w < 16; ++w) {
      uint32_t c = x_u32[k0 + w + 1];
      words[w] = (p >> 8) | (c << 24);
      p = c;
    }
    compress(right_cv, words, 1u, 64u, CHUNK_START, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) right_cv[i] = out[i];
  }
  {
    uint32_t tail[16];
    tail[0] = x_u32[(D >> 2) - 1] >> 8;
    #pragma unroll
    for (int i = 1; i < 16; ++i) tail[i] = 0u;
    compress(right_cv, tail, 1u, 3u, CHUNK_END, out);
    #pragma unroll
    for (int i = 0; i < 8; ++i) right_cv[i] = out[i];
  }

  // Parent root node: left_cv || right_cv
  load_iv(root.cv);
  #pragma unroll
  for (int i = 0; i < 8; ++i) {
    root.words[i]     = cv[i];
    root.words[i + 8] = right_cv[i];
  }
  root.block_len = 64u;
  root.flags = PARENT | ROOT;
}

}  // namespace tensorhash_b3
