#pragma once

// TensorHash v1.2 GPU Kernels (Zero-Stack, Zero-Spill):
//   - 64 MiB Light-Cache generation (`gen_light_cache_kernel`)
//   - 2 GiB Epoch Dataset row expansion (`expand_epoch_matrices_kernel`, K_MIX dependent lookups)
//   - Anchor-Dependent dynamic matrix selection (`select_idx0_kernel`, `select_next_idx_kernel`)
//   - Input generation, activation helper, final BLAKE3 PoW hash & target check

#include "blake3_device.cuh"
#include "fused_gemm_epilogue.cuh"

#include <cuda_runtime.h>
#include <stdint.h>

namespace tensorhash_v12 {

using tensorhash_fused::StreamWork;

struct Profile {
  const char* name;
  int D;
  int R;
  uint64_t epoch_blocks;
  uint32_t epoch_matrices;
  uint32_t light_cache_rows;
  uint32_t k_mix;
  uint32_t batch_shift;
  int act_shift;
  int act_round;
};

static constexpr Profile kMainnet = {"MAINNET", 1024, 8, 16384, 2048, 65536, 128, 9, 11, 1024};
static constexpr Profile kTiny    = {"TINY",      64, 4,    16,   32,   256,  16, 4,  7,   64};

struct WinnerRecord {
  uint64_t nonce;
  uint32_t pow_hash_u32[8];
};

// Host helper: Epoch Seed ("TensorCash-v1.2-EpochSeed" || le64(epoch))
inline void host_epoch_seed(uint64_t epoch, uint8_t seed_out[32]) {
  static const char kDom[] = "TensorCash-v1.2-EpochSeed";  // 25 bytes
  uint8_t msg[33];
  for (int i = 0; i < 25; ++i) msg[i] = static_cast<uint8_t>(kDom[i]);
  tensorhash_b3::store_le64(msg + 25, epoch);
  uint32_t out[16];
  tensorhash_b3::xof_block_single_input(msg, 33, 0, out);
  for (int i = 0; i < 8; ++i) tensorhash_b3::store_le32(seed_out + i * 4, out[i]);
}

// 1) Builds Light Cache (`light_cache_rows` x `D` bytes = 64 MiB on Mainnet).
//    1 thread = 64 bytes (1 BLAKE3 XOF output block).
__global__ void gen_light_cache_kernel(
    const uint32_t* __restrict__ epoch_seed_u32,
    uint32_t light_cache_rows,
    int D,
    uint32_t* __restrict__ lc_u32_out) {
  const uint32_t blocks_per_row = static_cast<uint32_t>(D >> 6);
  const uint64_t total_blocks = static_cast<uint64_t>(light_cache_rows) * blocks_per_row;
  const uint64_t gid = static_cast<uint64_t>(blockIdx.x) * blockDim.x + threadIdx.x;
  if (gid >= total_blocks) return;

  const uint32_t c = static_cast<uint32_t>(gid / blocks_per_row);
  const uint64_t out_ctr = gid % blocks_per_row;

  uint32_t seed[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) seed[i] = epoch_seed_u32[i];

  // "TensorCash-v1.2-LCRow" (21 B) || seed (32 B) || le32(c) (4 B) = 57 B
  uint32_t words[16];
  words[0]  = tensorhash_b3::DOM_W0;
  words[1]  = tensorhash_b3::DOM_W1;
  words[2]  = tensorhash_b3::DOM_W2;
  words[3]  = tensorhash_b3::DOM_W3;
  words[4]  = 0x6F52434Cu;  // "LCRo"
  words[5]  = 0x00000077u | (seed[0] << 8);
  words[6]  = (seed[0] >> 24) | (seed[1] << 8);
  words[7]  = (seed[1] >> 24) | (seed[2] << 8);
  words[8]  = (seed[2] >> 24) | (seed[3] << 8);
  words[9]  = (seed[3] >> 24) | (seed[4] << 8);
  words[10] = (seed[4] >> 24) | (seed[5] << 8);
  words[11] = (seed[5] >> 24) | (seed[6] << 8);
  words[12] = (seed[6] >> 24) | (seed[7] << 8);
  words[13] = (seed[7] >> 24) | (c << 8);
  words[14] = (c >> 24);
  words[15] = 0u;

  uint32_t iv[8];
  tensorhash_b3::load_iv(iv);
  uint32_t out_words[16];
  tensorhash_b3::compress(
      iv, words, out_ctr, 57u,
      tensorhash_b3::CHUNK_START | tensorhash_b3::CHUNK_END | tensorhash_b3::ROOT,
      out_words);

  uint32_t* dst = lc_u32_out + gid * 16u;
  #pragma unroll
  for (int i = 0; i < 16; ++i) dst[i] = out_words[i];
}

// 2) Expands `num_matrices` Epoch matrices (`D x D` bytes each) from Light Cache.
//    Grid = dim3(D, num_matrices), Block = W_WORDS (256 for D=1024, 16 for D=64).
//    Each thread owns 1 uint32_t word -> 100% coalesced 128 B cache-line reads, 0 spills.
__global__ void expand_epoch_matrices_kernel(
    const uint32_t* __restrict__ epoch_seed_u32,
    const uint32_t* __restrict__ lc_u32,
    uint32_t start_idx,
    int D,
    uint32_t light_cache_rows,
    uint32_t k_mix,
    uint32_t* __restrict__ dataset_u32_out) {
  __shared__ uint32_t s_row[256];
  __shared__ uint32_t s_idx[2];

  const uint32_t t = threadIdx.x;
  const uint32_t w_words = static_cast<uint32_t>(D >> 2);
  const uint32_t n_xof_blocks = static_cast<uint32_t>(D >> 6);
  const uint32_t row_j = blockIdx.x;
  const uint32_t mat_idx = start_idx + blockIdx.y;

  if (t < n_xof_blocks) {
    uint32_t seed[8];
    #pragma unroll
    for (int i = 0; i < 8; ++i) seed[i] = epoch_seed_u32[i];

    // "TensorCash-v1.2-RowSeed" (23 B) || seed (32 B) || le32(mat_idx) (4 B) || le32(row_j) (4 B) = 63 B
    uint32_t words[16];
    words[0]  = tensorhash_b3::DOM_W0;
    words[1]  = tensorhash_b3::DOM_W1;
    words[2]  = tensorhash_b3::DOM_W2;
    words[3]  = tensorhash_b3::DOM_W3;
    words[4]  = 0x53776F52u;  // "RowS"
    words[5]  = 0x00646565u | (seed[0] << 24);
    words[6]  = (seed[0] >> 8) | (seed[1] << 24);
    words[7]  = (seed[1] >> 8) | (seed[2] << 24);
    words[8]  = (seed[2] >> 8) | (seed[3] << 24);
    words[9]  = (seed[3] >> 8) | (seed[4] << 24);
    words[10] = (seed[4] >> 8) | (seed[5] << 24);
    words[11] = (seed[5] >> 8) | (seed[6] << 24);
    words[12] = (seed[6] >> 8) | (seed[7] << 24);
    words[13] = (seed[7] >> 8) | (mat_idx << 24);
    words[14] = (mat_idx >> 8) | (row_j << 24);
    words[15] = (row_j >> 8);

    uint32_t iv[8];
    tensorhash_b3::load_iv(iv);
    uint32_t out_words[16];
    tensorhash_b3::compress(
        iv, words, static_cast<uint64_t>(t), 63u,
        tensorhash_b3::CHUNK_START | tensorhash_b3::CHUNK_END | tensorhash_b3::ROOT,
        out_words);

    uint32_t* dst = s_row + (t << 4);
    #pragma unroll
    for (int i = 0; i < 16; ++i) dst[i] = out_words[i];
  }
  __syncthreads();

  uint32_t acc = s_row[t];
  const uint32_t w_mask = w_words - 1u;
  const uint32_t lc_mask = light_cache_rows - 1u;

  for (uint32_t step = 0; step < k_mix; ++step) {
    if (t == (step & w_mask)) {
      s_idx[step & 1u] = (acc ^ (step * tensorhash_fused::kMixConst)) & lc_mask;
    }
    __syncthreads();
    const uint32_t lc_row = s_idx[step & 1u];
    acc = (acc * tensorhash_fused::kFnvPrime) ^
          lc_u32[static_cast<size_t>(lc_row) * w_words + t];
  }

  const size_t out_row = static_cast<size_t>(blockIdx.y) * static_cast<size_t>(D) + row_j;
  dataset_u32_out[out_row * w_words + t] = acc;
}

// 3) Device-side Layer-0 selection (inside CUDA Graph, 1 thread per stream).
__global__ void select_idx0_kernel(
    const uint32_t* __restrict__ hdr_u32,
    StreamWork* __restrict__ work,
    uint32_t epoch_matrices,
    uint32_t batch_shift) {
  if (threadIdx.x != 0 || blockIdx.x != 0) return;

  const uint64_t bid = work->batch_id;
  work->base_nonce = bid << batch_shift;

  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  const uint32_t bid_lo = static_cast<uint32_t>(bid);
  const uint32_t bid_hi = static_cast<uint32_t>(bid >> 32);

  // "TensorCash-v1.2-Select0" (23 B) || hdr (32 B) || le64(bid) (8 B) = 63 B
  uint32_t words[16];
  words[0]  = tensorhash_b3::DOM_W0;
  words[1]  = tensorhash_b3::DOM_W1;
  words[2]  = tensorhash_b3::DOM_W2;
  words[3]  = tensorhash_b3::DOM_W3;
  words[4]  = 0x656C6553u;  // "Sele"
  words[5]  = 0x00307463u | (h[0] << 24);
  words[6]  = (h[0] >> 8) | (h[1] << 24);
  words[7]  = (h[1] >> 8) | (h[2] << 24);
  words[8]  = (h[2] >> 8) | (h[3] << 24);
  words[9]  = (h[3] >> 8) | (h[4] << 24);
  words[10] = (h[4] >> 8) | (h[5] << 24);
  words[11] = (h[5] >> 8) | (h[6] << 24);
  words[12] = (h[6] >> 8) | (h[7] << 24);
  words[13] = (h[7] >> 8) | (bid_lo << 24);
  words[14] = (bid_lo >> 8) | (bid_hi << 24);
  words[15] = (bid_hi >> 8);

  uint32_t iv[8];
  tensorhash_b3::load_iv(iv);
  uint32_t out[16];
  tensorhash_b3::compress(
      iv, words, 0u, 63u,
      tensorhash_b3::CHUNK_START | tensorhash_b3::CHUNK_END | tensorhash_b3::ROOT,
      out);

  work->mat_idx[0] = out[0] & (epoch_matrices - 1u);
}

// 4) Device-side Anchor-Dependent selection for layer `next_r` (1 <= next_r < R).
__global__ void select_next_idx_kernel(
    const uint32_t* __restrict__ hdr_u32,
    StreamWork* __restrict__ work,
    const uint32_t* __restrict__ x_anchor_u32,
    uint32_t next_r,
    int D,
    uint32_t epoch_matrices) {
  if (threadIdx.x != 0 || blockIdx.x != 0) return;

  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  tensorhash_b3::NextIdxRoot root;
  tensorhash_b3::prepare_next_idx_root_u32(h, work->batch_id, next_r, x_anchor_u32, D, root);

  const uint32_t mask = epoch_matrices - 1u;
  uint64_t out_ctr = 0;
  for (;;) {
    uint32_t out[16];
    tensorhash_b3::compress(root.cv, root.words, out_ctr++, root.block_len, root.flags, out);
    for (int w = 0; w < 16; ++w) {
      uint32_t cand = out[w] & mask;
      bool dup = false;
      for (uint32_t k = 0; k < next_r; ++k) {
        if (work->mat_idx[k] == cand) {
          dup = true;
          break;
        }
      }
      if (!dup) {
        work->mat_idx[next_r] = cand;
        return;
      }
    }
  }
}

__global__ void advance_batch_kernel(StreamWork* __restrict__ work, uint64_t stride) {
  if (threadIdx.x == 0 && blockIdx.x == 0) {
    work->batch_id += stride;
  }
}

__device__ __forceinline__ void gen_input_block_u32(
    const uint32_t hdr_u32[8],
    uint64_t nonce,
    uint64_t out_ctr,
    uint32_t out_words[16]) {
  const uint32_t n_lo = static_cast<uint32_t>(nonce);
  const uint32_t n_hi = static_cast<uint32_t>(nonce >> 32);

  // "TensorCash-v1.2-Input" (21 B) || header32 (32 B) || le64(nonce) (8 B) = 61 B
  uint32_t words[16];
  words[0]  = tensorhash_b3::DOM_W0;
  words[1]  = tensorhash_b3::DOM_W1;
  words[2]  = tensorhash_b3::DOM_W2;
  words[3]  = tensorhash_b3::DOM_W3;
  words[4]  = 0x75706E49u;  // "Inpu"
  words[5]  = 0x00000074u | (hdr_u32[0] << 8);
  words[6]  = (hdr_u32[0] >> 24) | (hdr_u32[1] << 8);
  words[7]  = (hdr_u32[1] >> 24) | (hdr_u32[2] << 8);
  words[8]  = (hdr_u32[2] >> 24) | (hdr_u32[3] << 8);
  words[9]  = (hdr_u32[3] >> 24) | (hdr_u32[4] << 8);
  words[10] = (hdr_u32[4] >> 24) | (hdr_u32[5] << 8);
  words[11] = (hdr_u32[5] >> 24) | (hdr_u32[6] << 8);
  words[12] = (hdr_u32[6] >> 24) | (hdr_u32[7] << 8);
  words[13] = (hdr_u32[7] >> 24) | (n_lo << 8);
  words[14] = (n_lo >> 24) | (n_hi << 8);
  words[15] = (n_hi >> 24);

  uint32_t iv[8];
  tensorhash_b3::load_iv(iv);
  tensorhash_b3::compress(
      iv, words, out_ctr, 61u,
      tensorhash_b3::CHUNK_START | tensorhash_b3::CHUNK_END | tensorhash_b3::ROOT,
      out_words);
}

__global__ void gen_inputs_kernel(
    const uint32_t* __restrict__ hdr_u32,
    uint64_t base_nonce,
    int batch_size,
    int D,
    int8_t* __restrict__ x0_out) {
  const int blocks_per_vec = D >> 6;
  const int total_blocks = batch_size * blocks_per_vec;
  const int gid = blockIdx.x * blockDim.x + threadIdx.x;
  if (gid >= total_blocks) return;

  const int b = gid / blocks_per_vec;
  const int out_ctr = gid % blocks_per_vec;
  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  uint32_t out_words[16];
  gen_input_block_u32(h, base_nonce + static_cast<uint64_t>(b), static_cast<uint64_t>(out_ctr), out_words);

  uint32_t* dst = reinterpret_cast<uint32_t*>(x0_out + static_cast<size_t>(gid) * 64u);
  #pragma unroll
  for (int i = 0; i < 16; ++i) dst[i] = out_words[i];
}

__global__ void gen_inputs_indirect_kernel(
    const uint32_t* __restrict__ hdr_u32,
    const StreamWork* __restrict__ work,
    int batch_size,
    int D,
    int8_t* __restrict__ x0_out) {
  const int blocks_per_vec = D >> 6;
  const int total_blocks = batch_size * blocks_per_vec;
  const int gid = blockIdx.x * blockDim.x + threadIdx.x;
  if (gid >= total_blocks) return;

  const int b = gid / blocks_per_vec;
  const int out_ctr = gid % blocks_per_vec;
  const uint64_t nonce = work->base_nonce + static_cast<uint64_t>(b);

  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  uint32_t out_words[16];
  gen_input_block_u32(h, nonce, static_cast<uint64_t>(out_ctr), out_words);

  uint32_t* dst = reinterpret_cast<uint32_t*>(x0_out + static_cast<size_t>(gid) * 64u);
  #pragma unroll
  for (int i = 0; i < 16; ++i) dst[i] = out_words[i];
}

__global__ void activate_vec4_kernel(
    const int32_t* __restrict__ acc_in,
    int8_t* __restrict__ x_out,
    int total_elems,
    int act_shift,
    int act_round) {
  const int idx4 = blockIdx.x * blockDim.x + threadIdx.x;
  if (idx4 * 4 >= total_elems) return;

  const int4 a = reinterpret_cast<const int4*>(acc_in)[idx4];
  uint8_t b0 = static_cast<uint8_t>(tensorhash_fused::activate_i32_to_i8(a.x, act_shift, act_round));
  uint8_t b1 = static_cast<uint8_t>(tensorhash_fused::activate_i32_to_i8(a.y, act_shift, act_round));
  uint8_t b2 = static_cast<uint8_t>(tensorhash_fused::activate_i32_to_i8(a.z, act_shift, act_round));
  uint8_t b3 = static_cast<uint8_t>(tensorhash_fused::activate_i32_to_i8(a.w, act_shift, act_round));
  uint32_t packed = static_cast<uint32_t>(b0) |
                    (static_cast<uint32_t>(b1) << 8) |
                    (static_cast<uint32_t>(b2) << 16) |
                    (static_cast<uint32_t>(b3) << 24);
  reinterpret_cast<uint32_t*>(x_out)[idx4] = packed;
}

__global__ void test_activation_kernel(
    const int32_t* __restrict__ in_acc,
    int8_t* __restrict__ out_i8,
    int n,
    int act_shift,
    int act_round) {
  int i = blockIdx.x * blockDim.x + threadIdx.x;
  if (i < n) out_i8[i] = tensorhash_fused::activate_i32_to_i8(in_acc[i], act_shift, act_round);
}

__device__ __forceinline__ bool meets_target_u32_dev(
    const uint32_t h[8], const uint32_t* __restrict__ target) {
  #pragma unroll
  for (int i = 7; i >= 0; --i) {
    uint32_t tv = target[i];
    if (h[i] != tv) return h[i] < tv;
  }
  return true;
}

__global__ void final_hash_and_check_kernel(
    const uint32_t* __restrict__ hdr_u32,
    uint64_t base_nonce,
    const int8_t* __restrict__ x_final,
    int batch_size,
    int D,
    const uint32_t* __restrict__ target_u32,
    uint32_t* __restrict__ all_hashes_u32_out,
    WinnerRecord* __restrict__ winners_out,
    uint32_t* __restrict__ winner_count,
    uint32_t max_winners) {
  const int b = blockIdx.x * blockDim.x + threadIdx.x;
  if (b >= batch_size) return;

  const uint64_t nonce = base_nonce + static_cast<uint64_t>(b);
  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  const uint32_t* x_u32 = reinterpret_cast<const uint32_t*>(x_final + static_cast<size_t>(b) * D);
  uint32_t pow_u32[8];
  tensorhash_b3::hash_final_pow_u32(h, nonce, x_u32, D, pow_u32);

  if (all_hashes_u32_out != nullptr) {
    uint32_t* dst = all_hashes_u32_out + static_cast<size_t>(b) * 8u;
    #pragma unroll
    for (int i = 0; i < 8; ++i) dst[i] = pow_u32[i];
  }

  if (target_u32 != nullptr && winner_count != nullptr && meets_target_u32_dev(pow_u32, target_u32)) {
    uint32_t slot = atomicAdd(winner_count, 1u);
    if (slot < max_winners && winners_out != nullptr) {
      winners_out[slot].nonce = nonce;
      #pragma unroll
      for (int i = 0; i < 8; ++i) winners_out[slot].pow_hash_u32[i] = pow_u32[i];
    }
  }
}

__global__ void final_hash_and_check_indirect_kernel(
    const uint32_t* __restrict__ hdr_u32,
    const StreamWork* __restrict__ work,
    const int8_t* __restrict__ x_final,
    int batch_size,
    int D,
    const uint32_t* __restrict__ target_u32,
    WinnerRecord* __restrict__ winners_out,
    uint32_t* __restrict__ winner_count,
    uint32_t max_winners) {
  const int b = blockIdx.x * blockDim.x + threadIdx.x;
  if (b >= batch_size) return;

  const uint64_t nonce = work->base_nonce + static_cast<uint64_t>(b);
  uint32_t h[8];
  #pragma unroll
  for (int i = 0; i < 8; ++i) h[i] = hdr_u32[i];

  const uint32_t* x_u32 = reinterpret_cast<const uint32_t*>(x_final + static_cast<size_t>(b) * D);
  uint32_t pow_u32[8];
  tensorhash_b3::hash_final_pow_u32(h, nonce, x_u32, D, pow_u32);

  if (target_u32 != nullptr && winner_count != nullptr && meets_target_u32_dev(pow_u32, target_u32)) {
    uint32_t slot = atomicAdd(winner_count, 1u);
    if (slot < max_winners && winners_out != nullptr) {
      winners_out[slot].nonce = nonce;
      #pragma unroll
      for (int i = 0; i < 8; ++i) winners_out[slot].pow_hash_u32[i] = pow_u32[i];
    }
  }
}

}  // namespace tensorhash_v12
