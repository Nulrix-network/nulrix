#pragma once

// Zero-dependency Fused INT8 Tensor-Core GEMM + TensorHash v1.2 Activation Epilogue.
//
// Computes one full TensorHash v1.2 layer without ever writing/reading int32 accumulators to VRAM:
//   midx        = work->mat_idx[layer_r]        (Anchor-Dependent dynamic index from device memory)
//   acc[b, j]   = sum_{k=0..D-1} X_in[b*D + k] * W[midx][j*D + k]   (int8 x int8 -> int32)
//   X_out[b, j] = activate_i32_to_i8(acc[b, j], act_shift, act_round) (fused in registers -> int8)
//
// Row 0 of X_out (`X_out[0 .. D]`) is automatically `x_anchor[layer_r + 1]`, consumed directly on
// device by `select_next_idx_kernel` inside the captured CUDA Graph (zero host synchronization).
//
// Matrix view:
//   A = X_in  [M=B, K=D] RowMajor (contiguous in k)
//   B = W^T   [K=D, N=D] ColMajor (W[j*D + k], contiguous in k)
//   C = X_out [M=B, N=D] RowMajor (contiguous in j)
//
// Architecture dispatch (all verified 0 B stack frame, 0/0 spills via ptxas -v):
//   - sm_80+ (Ampere/Ada/Blackwell: RTX 3080/4060Ti/4070/4090/5070Ti):
//       128x128x64 CTA, 8 warps (64x32), 3-stage cp.async pipeline (48 KiB SMEM),
//       0-bank-conflict XOR swizzle, mma.sync.aligned.m16n8k32.row.col.satfinite.s32.s8.s8.s32.
//   - sm_75 (Turing: CMP 50HX):
//       128x128x64 CTA, 8 warps (64x32), 2-stage double-buffered SMEM (32 KiB SMEM),
//       0-bank-conflict XOR swizzle, mma.sync.aligned.m8n8k16.row.col.satfinite.s32.s8.s8.s32.
//   - sm_70 (Volta: V100) + small-D fallback (TINY D=64):
//       64x64x32 CTA, 256 threads (4x4 tile/thread), __dp4a double-buffered SMEM (~9 KiB),
//       direct coalesced uint32_t int8 writes.

#include <cuda_runtime.h>
#include <stdint.h>

namespace tensorhash_fused {

static constexpr uint32_t kMixConst = 0x9E3779B1u;
static constexpr uint32_t kFnvPrime = 0x01000193u;

struct StreamWork {
  uint64_t batch_id;
  uint64_t base_nonce;
  uint32_t mat_idx[16];
};

__device__ __forceinline__ int8_t activate_i32_to_i8(
    int32_t acc, int act_shift, int act_round) {
  int32_t s = static_cast<int32_t>(static_cast<uint32_t>(acc) + static_cast<uint32_t>(act_round));
  int32_t q = s >> act_shift;
  q = max(-127, min(127, q));
  uint32_t u = static_cast<uint32_t>(acc) * kMixConst;
  uint8_t mix = static_cast<uint8_t>((u ^ (u >> 16)) & 0xFFu);
  uint8_t out_u8 = static_cast<uint8_t>(static_cast<int8_t>(q)) ^ mix;
  return static_cast<int8_t>(out_u8);
}

__device__ __forceinline__ uint16_t pack_act2(
    int32_t a0, int32_t a1, int act_shift, int act_round) {
  uint8_t b0 = static_cast<uint8_t>(activate_i32_to_i8(a0, act_shift, act_round));
  uint8_t b1 = static_cast<uint8_t>(activate_i32_to_i8(a1, act_shift, act_round));
  return static_cast<uint16_t>(b0) | (static_cast<uint16_t>(b1) << 8);
}

// 0-bank-conflict XOR swizzle for 128 x 64-byte tiles:
// Row r has 4 16-byte chunks (c4 in 0..3). Two consecutive rows occupy all 32 banks;
// XORing c4 with ((r >> 1) & 3) maps 8 consecutive rows' reads of the same c4 across
// all 32 distinct banks (0..31) with zero conflicts on both 16B writes and 4B MMA reads.
__device__ __forceinline__ int swizzle_off(int r, int c4) {
  return (r << 6) | ((c4 ^ ((r >> 1) & 3)) << 4);
}

// ---------------------------------------------------------------------------
// Path A: sm_80+ (Ampere / Ada / Blackwell) — m16n8k32 + 3-stage cp.async
// ---------------------------------------------------------------------------
#if __CUDA_ARCH__ >= 800
__device__ __forceinline__ void cp_async_cg_16_addr(uint32_t smem_addr, const void* gmem_ptr) {
  asm volatile("cp.async.cg.shared.global [%0], [%1], 16;\n" :: "r"(smem_addr), "l"(gmem_ptr));
}

__device__ __forceinline__ void cp_async_commit() {
  asm volatile("cp.async.commit_group;\n" ::: "memory");
}

template <int N>
__device__ __forceinline__ void cp_async_wait() {
  asm volatile("cp.async.wait_group %0;\n" :: "n"(N) : "memory");
}
#endif

__global__ void __launch_bounds__(256, 2) fused_gemm_act_sm80_kernel(
    const int8_t* __restrict__ epoch_base,
    const StreamWork* __restrict__ work,
    int layer_r,
    const int8_t* __restrict__ x_in,
    int8_t* __restrict__ x_out,
    int B,
    int D,
    int act_shift,
    int act_round) {
#if __CUDA_ARCH__ >= 800
  constexpr int kStages = 3;
  // 3 * (128*64 + 128*64) = 49,152 B = exact 48 KiB static SMEM (2 CTAs/SM on Ampere/Ada)
  __shared__ alignas(16) uint8_t smem_buf[kStages * 2 * 128 * 64];

  const int tid = threadIdx.x;
  const int ld_r0 = tid >> 2;   // 0..63
  const int ld_c4 = tid & 3;    // 0..3
  const uint32_t smem_base = static_cast<uint32_t>(__cvta_generic_to_shared(smem_buf));
  const uint32_t sw_off0 = static_cast<uint32_t>(swizzle_off(ld_r0, ld_c4));
  const uint32_t sw_off1 = static_cast<uint32_t>(swizzle_off(ld_r0 + 64, ld_c4));

  const int gm0 = static_cast<int>(blockIdx.y) * 128 + ld_r0;
  const int gn0 = static_cast<int>(blockIdx.x) * 128 + ld_r0;
  const bool valid_a0 = (gm0 < B);
  const bool valid_a1 = (gm0 + 64 < B);

  const uint32_t midx = work->mat_idx[layer_r];
  const int8_t* __restrict__ W =
      epoch_base + static_cast<size_t>(midx) * static_cast<size_t>(D) * static_cast<size_t>(D);
  const size_t k_col_off = static_cast<size_t>(ld_c4 << 4);
  const int8_t* g_a0 = x_in + static_cast<size_t>(gm0) * D + k_col_off;
  const int8_t* g_a1 = g_a0 + static_cast<size_t>(64) * D;
  const int8_t* g_b0 = W + static_cast<size_t>(gn0) * D + k_col_off;
  const int8_t* g_b1 = g_b0 + static_cast<size_t>(64) * D;

  const int k_tiles = D >> 6;  // D / 64

  auto issue_tile = [&](int kt, int s) {
    const uint32_t stage_off = static_cast<uint32_t>(s) * 16384u;
    const size_t k_step = static_cast<size_t>(kt) << 6;

    if (valid_a0) {
      cp_async_cg_16_addr(smem_base + stage_off + sw_off0, g_a0 + k_step);
    } else {
      *reinterpret_cast<uint4*>(smem_buf + stage_off + sw_off0) = make_uint4(0, 0, 0, 0);
    }
    if (valid_a1) {
      cp_async_cg_16_addr(smem_base + stage_off + sw_off1, g_a1 + k_step);
    } else {
      *reinterpret_cast<uint4*>(smem_buf + stage_off + sw_off1) = make_uint4(0, 0, 0, 0);
    }

    cp_async_cg_16_addr(smem_base + stage_off + 8192u + sw_off0, g_b0 + k_step);
    cp_async_cg_16_addr(smem_base + stage_off + 8192u + sw_off1, g_b1 + k_step);
    cp_async_commit();
  };

  int32_t acc[4][4][4];
  #pragma unroll
  for (int m = 0; m < 4; ++m)
    #pragma unroll
    for (int n = 0; n < 4; ++n)
      acc[m][n][0] = acc[m][n][1] = acc[m][n][2] = acc[m][n][3] = 0;

  // Prologue: fill stages 0 and 1
  issue_tile(0, 0);
  if (k_tiles > 1) issue_tile(1, 1);

  const int warp_id = tid >> 5;
  const int lane = tid & 31;
  const int warp_m_base = (warp_id >> 2) * 64 + (lane >> 2);  // row 0 of warp's m=0 tile
  const int warp_n_base = (warp_id & 3) * 32 + (lane >> 2);   // row 0 of warp's n=0 tile
  const int t4 = (lane & 3) << 2;

  int s_rd = 0;
  int s_wr = 2;

  for (int kt = 0; kt < k_tiles; ++kt) {
    if (kt + 2 < k_tiles) {
      issue_tile(kt + 2, s_wr);
      s_wr = (s_wr == 2) ? 0 : (s_wr + 1);
      cp_async_wait<2>();
    } else if (kt + 1 < k_tiles) {
      cp_async_wait<1>();
    } else {
      cp_async_wait<0>();
    }
    __syncthreads();

    const uint8_t* sa = smem_buf + static_cast<uint32_t>(s_rd) * 16384u;
    const uint8_t* sb = sa + 8192u;
    s_rd = (s_rd == 2) ? 0 : (s_rd + 1);

    #pragma unroll 1
    for (int k_sub = 0; k_sub < 2; ++k_sub) {
      const int c4_lo = k_sub << 1;
      const int c4_hi = c4_lo | 1;

      uint32_t b_reg[4][2];
      #pragma unroll
      for (int n = 0; n < 4; ++n) {
        const int rn = warp_n_base + (n << 3);
        b_reg[n][0] = *reinterpret_cast<const uint32_t*>(sb + swizzle_off(rn, c4_lo) + t4);
        b_reg[n][1] = *reinterpret_cast<const uint32_t*>(sb + swizzle_off(rn, c4_hi) + t4);
      }

      // Stream a_reg one m-tile at a time (4 regs instead of 16) -> eliminates 64 B stack/spill
      #pragma unroll
      for (int m = 0; m < 4; ++m) {
        const int r0 = warp_m_base + (m << 4);
        const int r1 = r0 + 8;
        const uint32_t a0 = *reinterpret_cast<const uint32_t*>(sa + swizzle_off(r0, c4_lo) + t4);
        const uint32_t a1 = *reinterpret_cast<const uint32_t*>(sa + swizzle_off(r1, c4_lo) + t4);
        const uint32_t a2 = *reinterpret_cast<const uint32_t*>(sa + swizzle_off(r0, c4_hi) + t4);
        const uint32_t a3 = *reinterpret_cast<const uint32_t*>(sa + swizzle_off(r1, c4_hi) + t4);

        #pragma unroll
        for (int n = 0; n < 4; ++n) {
          asm volatile(
              "mma.sync.aligned.m16n8k32.row.col.satfinite.s32.s8.s8.s32 "
              "{%0,%1,%2,%3}, {%4,%5,%6,%7}, {%8,%9}, {%0,%1,%2,%3};\n"
              : "+r"(acc[m][n][0]), "+r"(acc[m][n][1]),
                "+r"(acc[m][n][2]), "+r"(acc[m][n][3])
              : "r"(a0), "r"(a1), "r"(a2), "r"(a3),
                "r"(b_reg[n][0]), "r"(b_reg[n][1]));
        }
      }
    }
    __syncthreads();
  }

  // Fused Epilogue: activate int32 -> int8 in registers, stage 16 KiB in reused SMEM,
  // then stream 100% coalesced 128-bit uint4 stores directly to X_out (ZERO int32 VRAM traffic).
  uint8_t* smem_out = smem_buf;  // 128 x 128 int8 = 16 KiB <= 48 KiB
  const int ep_warp_n = (warp_id & 3) * 32 + ((lane & 3) << 1);

  #pragma unroll
  for (int m = 0; m < 4; ++m) {
    const int r0 = warp_m_base + (m << 4);
    const int r1 = r0 + 8;
    #pragma unroll
    for (int n = 0; n < 4; ++n) {
      const int c0 = ep_warp_n + (n << 3);
      *reinterpret_cast<uint16_t*>(smem_out + (r0 << 7) + c0) =
          pack_act2(acc[m][n][0], acc[m][n][1], act_shift, act_round);
      *reinterpret_cast<uint16_t*>(smem_out + (r1 << 7) + c0) =
          pack_act2(acc[m][n][2], acc[m][n][3], act_shift, act_round);
    }
  }
  __syncthreads();

  const int block_n = static_cast<int>(blockIdx.x) * 128;
  const int block_m = static_cast<int>(blockIdx.y) * 128;
  #pragma unroll
  for (int i = 0; i < 4; ++i) {
    const int chunk = (i << 8) + tid;  // 0..1023 (128x128 / 16)
    const int r = chunk >> 3;          // 0..127
    const int c16 = (chunk & 7) << 4;  // 0, 16, ..., 112
    const int gm = block_m + r;
    if (gm < B) {
      *reinterpret_cast<uint4*>(x_out + static_cast<size_t>(gm) * D + block_n + c16) =
          *reinterpret_cast<const uint4*>(smem_out + (r << 7) + c16);
    }
  }
#endif
}

// ---------------------------------------------------------------------------
// Path B: sm_75 (Turing: CMP 50HX) — m8n8k16 + 2-stage double buffer
// ---------------------------------------------------------------------------
__global__ void __launch_bounds__(256, 2) fused_gemm_act_sm75_kernel(
    const int8_t* __restrict__ epoch_base,
    const StreamWork* __restrict__ work,
    int layer_r,
    const int8_t* __restrict__ x_in,
    int8_t* __restrict__ x_out,
    int B,
    int D,
    int act_shift,
    int act_round) {
#if __CUDA_ARCH__ >= 750
  // 2 * (128*64 + 128*64) = 32,768 B (2 CTAs/SM on Turing 64 KiB SMEM)
  __shared__ alignas(16) uint8_t smem_buf[2 * 2 * 128 * 64];

  const int block_n = blockIdx.x * 128;
  const int block_m = blockIdx.y * 128;
  const int tid = threadIdx.x;
  const int warp_id = tid >> 5;
  const int lane = tid & 31;
  const int warp_m = warp_id >> 2;  // 0..1 -> 64 rows/warp
  const int warp_n = warp_id & 3;   // 0..3 -> 32 cols/warp
  const int group = lane >> 2;      // 0..7
  const int t4 = (lane & 3) << 2;   // 0, 4, 8, 12

  const uint32_t midx = work->mat_idx[layer_r];
  const int8_t* __restrict__ W = epoch_base + static_cast<size_t>(midx) * static_cast<size_t>(D) * static_cast<size_t>(D);

  auto stage_a = [&](int s) -> uint8_t* { return smem_buf + s * 16384; };
  auto stage_b = [&](int s) -> uint8_t* { return smem_buf + s * 16384 + 8192; };

  const int ld_r0 = tid >> 2;
  const int ld_c4 = tid & 3;
  const int sw_off0 = swizzle_off(ld_r0, ld_c4);
  const int sw_off1 = swizzle_off(ld_r0 + 64, ld_c4);
  const int gm0 = block_m + ld_r0;
  const int gm1 = gm0 + 64;
  const int gn0 = block_n + ld_r0;
  const int gn1 = gn0 + 64;
  const int k_tiles = D >> 6;

  auto fetch_gmem = [&](int kt, uint4& a0, uint4& a1, uint4& b0, uint4& b1) {
    const int k_base = (kt << 6) + (ld_c4 << 4);
    a0 = (gm0 < B) ? *reinterpret_cast<const uint4*>(x_in + static_cast<size_t>(gm0) * D + k_base) : make_uint4(0, 0, 0, 0);
    a1 = (gm1 < B) ? *reinterpret_cast<const uint4*>(x_in + static_cast<size_t>(gm1) * D + k_base) : make_uint4(0, 0, 0, 0);
    b0 = *reinterpret_cast<const uint4*>(W + static_cast<size_t>(gn0) * D + k_base);
    b1 = *reinterpret_cast<const uint4*>(W + static_cast<size_t>(gn1) * D + k_base);
  };

  auto store_smem = [&](int s, const uint4& a0, const uint4& a1, const uint4& b0, const uint4& b1) {
    uint8_t* sa = stage_a(s);
    uint8_t* sb = stage_b(s);
    *reinterpret_cast<uint4*>(sa + sw_off0) = a0;
    *reinterpret_cast<uint4*>(sa + sw_off1) = a1;
    *reinterpret_cast<uint4*>(sb + sw_off0) = b0;
    *reinterpret_cast<uint4*>(sb + sw_off1) = b1;
  };

  int32_t acc[8][4][2];
  #pragma unroll
  for (int m = 0; m < 8; ++m)
    #pragma unroll
    for (int n = 0; n < 4; ++n)
      acc[m][n][0] = acc[m][n][1] = 0;

  // Prologue: load tile 0 into stage 0
  uint4 ga0, ga1, gb0, gb1;
  fetch_gmem(0, ga0, ga1, gb0, gb1);
  store_smem(0, ga0, ga1, gb0, gb1);
  __syncthreads();

  for (int kt = 0; kt < k_tiles; ++kt) {
    const int cur_s = kt & 1;
    const int nxt_s = cur_s ^ 1;
    const uint8_t* sa = stage_a(cur_s);
    const uint8_t* sb = stage_b(cur_s);

    // Overlap next tile's global loads with Tensor-Core execution of current stage
    if (kt + 1 < k_tiles) {
      fetch_gmem(kt + 1, ga0, ga1, gb0, gb1);
    }

    #pragma unroll
    for (int k_sub = 0; k_sub < 4; ++k_sub) {
      uint32_t a_reg[8];
      #pragma unroll
      for (int m = 0; m < 8; ++m) {
        const int rm = warp_m * 64 + m * 8 + group;
        a_reg[m] = *reinterpret_cast<const uint32_t*>(sa + swizzle_off(rm, k_sub) + t4);
      }

      uint32_t b_reg[4];
      #pragma unroll
      for (int n = 0; n < 4; ++n) {
        const int rn = warp_n * 32 + n * 8 + group;
        b_reg[n] = *reinterpret_cast<const uint32_t*>(sb + swizzle_off(rn, k_sub) + t4);
      }

      #pragma unroll
      for (int m = 0; m < 8; ++m) {
        #pragma unroll
        for (int n = 0; n < 4; ++n) {
          asm volatile(
              "mma.sync.aligned.m8n8k16.row.col.satfinite.s32.s8.s8.s32 "
              "{%0,%1}, {%2}, {%3}, {%0,%1};\n"
              : "+r"(acc[m][n][0]), "+r"(acc[m][n][1])
              : "r"(a_reg[m]), "r"(b_reg[n]));
        }
      }
    }

    if (kt + 1 < k_tiles) {
      store_smem(nxt_s, ga0, ga1, gb0, gb1);
      __syncthreads();
    }
  }
  __syncthreads();

  // Fused Epilogue via reused SMEM -> 100% coalesced uint4 int8 stores
  uint8_t* smem_out = smem_buf;
  const int t2 = (lane & 3) << 1;

  #pragma unroll
  for (int m = 0; m < 8; ++m) {
    const int rm = warp_m * 64 + m * 8 + group;
    #pragma unroll
    for (int n = 0; n < 4; ++n) {
      const int c0 = warp_n * 32 + n * 8 + t2;
      *reinterpret_cast<uint16_t*>(smem_out + (rm << 7) + c0) =
          pack_act2(acc[m][n][0], acc[m][n][1], act_shift, act_round);
    }
  }
  __syncthreads();

  #pragma unroll
  for (int i = 0; i < 4; ++i) {
    const int chunk = (i << 8) + tid;
    const int r = chunk >> 3;
    const int c16 = (chunk & 7) << 4;
    const int gm = block_m + r;
    if (gm < B) {
      *reinterpret_cast<uint4*>(x_out + static_cast<size_t>(gm) * D + block_n + c16) =
          *reinterpret_cast<const uint4*>(smem_out + (r << 7) + c16);
    }
  }
#endif
}

// ---------------------------------------------------------------------------
// Path C: sm_70 (Volta V100) + Small-D (TINY D=64) — Fused __dp4a GEMM
// ---------------------------------------------------------------------------
__global__ void __launch_bounds__(256, 2) fused_gemm_act_dp4a_kernel(
    const int8_t* __restrict__ epoch_base,
    const StreamWork* __restrict__ work,
    int layer_r,
    const int8_t* __restrict__ x_in,
    int8_t* __restrict__ x_out,
    int B,
    int D,
    int act_shift,
    int act_round) {
  // 2 stages x (64x9 u32 + 64x9 u32) = 9216 B SMEM (padded stride 9 avoids bank conflicts)
  __shared__ uint32_t smA[2][64][9];
  __shared__ uint32_t smB[2][64][9];

  const int block_n = blockIdx.x * 64;
  const int block_m = blockIdx.y * 64;
  const int tid = threadIdx.x;
  const int tx = tid & 15;  // 0..15 -> 4 cols/thread
  const int ty = tid >> 4;  // 0..15 -> 4 rows/thread

  const uint32_t midx = work->mat_idx[layer_r];
  const int8_t* __restrict__ W = epoch_base + static_cast<size_t>(midx) * static_cast<size_t>(D) * static_cast<size_t>(D);

  // 256 threads load 64x32 B = 256 x 8B (uint2) per tile: row = tid >> 2, col_u2 = tid & 3
  const int ld_r = tid >> 2;
  const int ld_u2 = tid & 3;
  const int gm = block_m + ld_r;
  const int gn = block_n + ld_r;
  const int k_tiles = D >> 5;  // D / 32

  int32_t acc[4][4];
  #pragma unroll
  for (int mi = 0; mi < 4; ++mi)
    #pragma unroll
    for (int ni = 0; ni < 4; ++ni)
      acc[mi][ni] = 0;

  auto fetch_u2 = [&](int kt, uint2& a_v, uint2& b_v) {
    const int k_off = (kt << 5) + (ld_u2 << 3);
    a_v = (gm < B) ? *reinterpret_cast<const uint2*>(x_in + static_cast<size_t>(gm) * D + k_off) : make_uint2(0, 0);
    b_v = *reinterpret_cast<const uint2*>(W + static_cast<size_t>(gn) * D + k_off);
  };

  uint2 ga, gb;
  fetch_u2(0, ga, gb);
  smA[0][ld_r][ld_u2 * 2]     = ga.x;
  smA[0][ld_r][ld_u2 * 2 + 1] = ga.y;
  smB[0][ld_r][ld_u2 * 2]     = gb.x;
  smB[0][ld_r][ld_u2 * 2 + 1] = gb.y;
  __syncthreads();

  for (int kt = 0; kt < k_tiles; ++kt) {
    const int cur = kt & 1;
    const int nxt = cur ^ 1;
    if (kt + 1 < k_tiles) fetch_u2(kt + 1, ga, gb);

    #pragma unroll
    for (int ks = 0; ks < 8; ++ks) {
      int32_t a[4], b[4];
      #pragma unroll
      for (int mi = 0; mi < 4; ++mi) a[mi] = static_cast<int32_t>(smA[cur][ty * 4 + mi][ks]);
      #pragma unroll
      for (int ni = 0; ni < 4; ++ni) b[ni] = static_cast<int32_t>(smB[cur][tx * 4 + ni][ks]);
      #pragma unroll
      for (int mi = 0; mi < 4; ++mi)
        #pragma unroll
        for (int ni = 0; ni < 4; ++ni)
          acc[mi][ni] = __dp4a(a[mi], b[ni], acc[mi][ni]);
    }

    if (kt + 1 < k_tiles) {
      smA[nxt][ld_r][ld_u2 * 2]     = ga.x;
      smA[nxt][ld_r][ld_u2 * 2 + 1] = ga.y;
      smB[nxt][ld_r][ld_u2 * 2]     = gb.x;
      smB[nxt][ld_r][ld_u2 * 2 + 1] = gb.y;
      __syncthreads();
    }
  }

  // Direct register-to-global fused activation (ZERO int32 VRAM traffic, coalesced 32-bit writes)
  const int base_col = block_n + tx * 4;
  #pragma unroll
  for (int mi = 0; mi < 4; ++mi) {
    const int row = block_m + ty * 4 + mi;
    if (row < B) {
      uint8_t o0 = static_cast<uint8_t>(activate_i32_to_i8(acc[mi][0], act_shift, act_round));
      uint8_t o1 = static_cast<uint8_t>(activate_i32_to_i8(acc[mi][1], act_shift, act_round));
      uint8_t o2 = static_cast<uint8_t>(activate_i32_to_i8(acc[mi][2], act_shift, act_round));
      uint8_t o3 = static_cast<uint8_t>(activate_i32_to_i8(acc[mi][3], act_shift, act_round));
      uint32_t packed = static_cast<uint32_t>(o0) |
                        (static_cast<uint32_t>(o1) << 8) |
                        (static_cast<uint32_t>(o2) << 16) |
                        (static_cast<uint32_t>(o3) << 24);
      *reinterpret_cast<uint32_t*>(x_out + static_cast<size_t>(row) * D + base_col) = packed;
    }
  }
}

inline void launch_fused_layer(
    int sm_version,
    cudaStream_t stream,
    const int8_t* d_epoch,
    const StreamWork* d_work,
    int layer_r,
    const int8_t* d_x_in,
    int8_t* d_x_out,
    int B,
    int D,
    int act_shift,
    int act_round) {
  if (sm_version >= 80 && (D % 128) == 0) {
    dim3 grid(D / 128, (B + 127) / 128);
    fused_gemm_act_sm80_kernel<<<grid, 256, 0, stream>>>(
        d_epoch, d_work, layer_r, d_x_in, d_x_out, B, D, act_shift, act_round);
  } else if (sm_version >= 75 && (D % 128) == 0) {
    dim3 grid(D / 128, (B + 127) / 128);
    fused_gemm_act_sm75_kernel<<<grid, 256, 0, stream>>>(
        d_epoch, d_work, layer_r, d_x_in, d_x_out, B, D, act_shift, act_round);
  } else {
    dim3 grid(D / 64, (B + 63) / 64);
    fused_gemm_act_dp4a_kernel<<<grid, 256, 0, stream>>>(
        d_epoch, d_work, layer_r, d_x_in, d_x_out, B, D, act_shift, act_round);
  }
}

}  // namespace tensorhash_fused
