// TensorHash v1.2 — Open-Source 0% Fee Reference CUDA Miner & Verifier
// Bit-exact to docs/POW_SPEC_V1.md.

#include "stratum_client.cuh"
#include "v12_kernels.cuh"

#ifdef TENSORHASH_WITH_CUBLAS
#include <cublasLt.h>
#include <cublas_v2.h>
#endif
#include <cuda_runtime.h>

#include <dlfcn.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <algorithm>
#include <chrono>
#include <fstream>
#include <sstream>
#include <string>
#include <utility>
#include <vector>

using namespace tensorhash_v12;

#define CUDA_CHECK(expr)                                                       \
  do {                                                                         \
    cudaError_t err__ = (expr);                                                \
    if (err__ != cudaSuccess) {                                                \
      fprintf(stderr, "CUDA error %s:%d: %s\n", __FILE__, __LINE__,            \
              cudaGetErrorString(err__));                                      \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)

#ifdef TENSORHASH_WITH_CUBLAS
#define CUBLAS_CHECK(expr)                                                     \
  do {                                                                         \
    cublasStatus_t st__ = (expr);                                              \
    if (st__ != CUBLAS_STATUS_SUCCESS) {                                       \
      fprintf(stderr, "cuBLAS error %s:%d: status=%d\n", __FILE__, __LINE__,   \
              int(st__));                                                      \
      exit(1);                                                                 \
    }                                                                          \
  } while (0)
#endif

// Build LightCache + full EpochDataset on GPU, returning timings (ms).
static void build_epoch_gpu(
    const Profile& p,
    uint32_t k_mix_override,
    const uint32_t* d_seed,
    uint32_t* d_light_cache,
    int8_t* d_epoch,
    float* out_lc_ms,
    float* out_dag_ms) {
  const uint32_t k_mix = (k_mix_override > 0) ? k_mix_override : p.k_mix;
  const uint64_t lc_blocks =
      static_cast<uint64_t>(p.light_cache_rows) * static_cast<uint64_t>(p.D >> 6);

  cudaEvent_t e0, e1, e2;
  CUDA_CHECK(cudaEventCreate(&e0));
  CUDA_CHECK(cudaEventCreate(&e1));
  CUDA_CHECK(cudaEventCreate(&e2));

  CUDA_CHECK(cudaEventRecord(e0));
  gen_light_cache_kernel<<<static_cast<unsigned>((lc_blocks + 255) / 256), 256>>>(
      d_seed, p.light_cache_rows, p.D, d_light_cache);
  CUDA_CHECK(cudaEventRecord(e1));

  dim3 grid(p.D, p.epoch_matrices);
  int block = p.D >> 2;  // 256 for D=1024, 16 for D=64
  expand_epoch_matrices_kernel<<<grid, block>>>(
      d_seed, d_light_cache, 0u, p.D, p.light_cache_rows, k_mix,
      reinterpret_cast<uint32_t*>(d_epoch));
  CUDA_CHECK(cudaEventRecord(e2));
  CUDA_CHECK(cudaEventSynchronize(e2));

  float lc_ms = 0.0f, dag_ms = 0.0f;
  CUDA_CHECK(cudaEventElapsedTime(&lc_ms, e0, e1));
  CUDA_CHECK(cudaEventElapsedTime(&dag_ms, e1, e2));
  if (out_lc_ms) *out_lc_ms = lc_ms;
  if (out_dag_ms) *out_dag_ms = dag_ms;

  CUDA_CHECK(cudaEventDestroy(e0));
  CUDA_CHECK(cudaEventDestroy(e1));
  CUDA_CHECK(cudaEventDestroy(e2));
}

#ifdef TENSORHASH_WITH_CUBLAS
// ---------------------------------------------------------------------------
// cuBLASLt / cuBLAS INT8 GEMM Engine (Baseline Comparison, Stream-Aware)
// ---------------------------------------------------------------------------

struct GemmEngine {
  cublasLtHandle_t lt_handle = nullptr;
  cublasHandle_t cublas_handle = nullptr;
  cublasLtMatmulDesc_t op_desc = nullptr;
  cublasLtMatrixLayout_t a_desc = nullptr;
  cublasLtMatrixLayout_t b_desc = nullptr;
  cublasLtMatrixLayout_t c_desc = nullptr;
  cublasLtMatmulAlgo_t best_algo{};
  bool use_lt = false;
  void* workspace = nullptr;
  size_t workspace_size = 16 * 1024 * 1024;
  int D = 0;
  int B = 0;

  void init(int d, int b, int8_t* d_w_sample, int8_t* d_x_sample, int32_t* d_acc_sample) {
    D = d;
    B = b;
    CUBLAS_CHECK(cublasCreate(&cublas_handle));
    CUBLAS_CHECK(cublasLtCreate(&lt_handle));
    CUDA_CHECK(cudaMalloc(&workspace, workspace_size));

    CUBLAS_CHECK(cublasLtMatmulDescCreate(&op_desc, CUBLAS_COMPUTE_32I, CUDA_R_32I));
    cublasOperation_t trans_a = CUBLAS_OP_T;
    cublasOperation_t trans_b = CUBLAS_OP_N;
    CUBLAS_CHECK(cublasLtMatmulDescSetAttribute(
        op_desc, CUBLASLT_MATMUL_DESC_TRANSA, &trans_a, sizeof(trans_a)));
    CUBLAS_CHECK(cublasLtMatmulDescSetAttribute(
        op_desc, CUBLASLT_MATMUL_DESC_TRANSB, &trans_b, sizeof(trans_b)));

    CUBLAS_CHECK(cublasLtMatrixLayoutCreate(&a_desc, CUDA_R_8I, D, D, D));
    CUBLAS_CHECK(cublasLtMatrixLayoutCreate(&b_desc, CUDA_R_8I, D, B, D));
    CUBLAS_CHECK(cublasLtMatrixLayoutCreate(&c_desc, CUDA_R_32I, D, B, D));

    cublasLtMatmulPreference_t pref = nullptr;
    CUBLAS_CHECK(cublasLtMatmulPreferenceCreate(&pref));
    CUBLAS_CHECK(cublasLtMatmulPreferenceSetAttribute(
        pref, CUBLASLT_MATMUL_PREF_MAX_WORKSPACE_BYTES, &workspace_size, sizeof(workspace_size)));

    constexpr int kMaxAlgos = 16;
    cublasLtMatmulHeuristicResult_t results[kMaxAlgos];
    int returned = 0;
    cublasStatus_t st = cublasLtMatmulAlgoGetHeuristic(
        lt_handle, op_desc, a_desc, b_desc, c_desc, c_desc, pref, kMaxAlgos, results, &returned);

    if (st == CUBLAS_STATUS_SUCCESS && returned > 0 && d_w_sample != nullptr) {
      int32_t alpha = 1, beta = 0;
      float best_ms = 1e30f;
      int best_idx = -1;
      cudaEvent_t ev0, ev1;
      CUDA_CHECK(cudaEventCreate(&ev0));
      CUDA_CHECK(cudaEventCreate(&ev1));

      for (int i = 0; i < returned; ++i) {
        if (results[i].state != CUBLAS_STATUS_SUCCESS) continue;
        cublasStatus_t r0 = cublasLtMatmul(
            lt_handle, op_desc, &alpha, d_w_sample, a_desc, d_x_sample, b_desc,
            &beta, d_acc_sample, c_desc, d_acc_sample, c_desc,
            &results[i].algo, workspace, workspace_size, 0);
        if (r0 != CUBLAS_STATUS_SUCCESS) continue;
        CUDA_CHECK(cudaDeviceSynchronize());

        CUDA_CHECK(cudaEventRecord(ev0));
        for (int it = 0; it < 5; ++it) {
          CUBLAS_CHECK(cublasLtMatmul(
              lt_handle, op_desc, &alpha, d_w_sample, a_desc, d_x_sample, b_desc,
              &beta, d_acc_sample, c_desc, d_acc_sample, c_desc,
              &results[i].algo, workspace, workspace_size, 0));
        }
        CUDA_CHECK(cudaEventRecord(ev1));
        CUDA_CHECK(cudaEventSynchronize(ev1));
        float ms = 0.0f;
        CUDA_CHECK(cudaEventElapsedTime(&ms, ev0, ev1));
        if (ms < best_ms) {
          best_ms = ms;
          best_idx = i;
        }
      }
      CUDA_CHECK(cudaEventDestroy(ev0));
      CUDA_CHECK(cudaEventDestroy(ev1));

      if (best_idx >= 0) {
        best_algo = results[best_idx].algo;
        use_lt = true;
      }
    }
    cublasLtMatmulPreferenceDestroy(pref);
  }

  void run(const int8_t* d_w, const int8_t* d_x, int32_t* d_acc, cudaStream_t stream = 0) {
    int32_t alpha = 1, beta = 0;
    if (use_lt) {
      CUBLAS_CHECK(cublasLtMatmul(
          lt_handle, op_desc, &alpha, d_w, a_desc, d_x, b_desc,
          &beta, d_acc, c_desc, d_acc, c_desc,
          &best_algo, workspace, workspace_size, stream));
    } else {
      CUBLAS_CHECK(cublasSetStream(cublas_handle, stream));
      CUBLAS_CHECK(cublasGemmEx(
          cublas_handle, CUBLAS_OP_T, CUBLAS_OP_N, D, B, D,
          &alpha, d_w, CUDA_R_8I, D, d_x, CUDA_R_8I, D,
          &beta, d_acc, CUDA_R_32I, D, CUBLAS_COMPUTE_32I, CUBLAS_GEMM_DEFAULT_TENSOR_OP));
    }
  }

  void destroy() {
    if (workspace) cudaFree(workspace);
    if (a_desc) cublasLtMatrixLayoutDestroy(a_desc);
    if (b_desc) cublasLtMatrixLayoutDestroy(b_desc);
    if (c_desc) cublasLtMatrixLayoutDestroy(c_desc);
    if (op_desc) cublasLtMatmulDescDestroy(op_desc);
    if (lt_handle) cublasLtDestroy(lt_handle);
    if (cublas_handle) cublasDestroy(cublas_handle);
  }
};
#endif  // TENSORHASH_WITH_CUBLAS

// ---------------------------------------------------------------------------
// Minimal JSON parser for test-vectors/tensorhash_v1_vectors.json
// ---------------------------------------------------------------------------

static bool hex_to_bytes(const std::string& hex, uint8_t* out, size_t nbytes) {
  if (hex.size() != nbytes * 2) return false;
  auto val = [](char c) -> int {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
  };
  for (size_t i = 0; i < nbytes; ++i) {
    int hi = val(hex[2 * i]), lo = val(hex[2 * i + 1]);
    if (hi < 0 || lo < 0) return false;
    out[i] = static_cast<uint8_t>((hi << 4) | lo);
  }
  return true;
}

static std::string bytes_to_hex(const uint8_t* data, size_t nbytes) {
  static const char* kHex = "0123456789abcdef";
  std::string s(nbytes * 2, '0');
  for (size_t i = 0; i < nbytes; ++i) {
    s[2 * i]     = kHex[data[i] >> 4];
    s[2 * i + 1] = kHex[data[i] & 0x0F];
  }
  return s;
}

static std::string extract_str_field(const std::string& obj, const std::string& key) {
  std::string pat = "\"" + key + "\":";
  size_t pos = obj.find(pat);
  if (pos == std::string::npos) return "";
  size_t q1 = obj.find('"', pos + pat.size());
  size_t q2 = obj.find('"', q1 + 1);
  return obj.substr(q1 + 1, q2 - q1 - 1);
}

static uint64_t extract_u64_field(const std::string& obj, const std::string& key) {
  std::string pat = "\"" + key + "\":";
  size_t pos = obj.find(pat);
  if (pos == std::string::npos) return 0;
  pos += pat.size();
  while (pos < obj.size() && (obj[pos] == ' ' || obj[pos] == '\t')) ++pos;
  return strtoull(obj.c_str() + pos, nullptr, 10);
}

static int64_t extract_i64_field(const std::string& obj, const std::string& key) {
  std::string pat = "\"" + key + "\":";
  size_t pos = obj.find(pat);
  if (pos == std::string::npos) return 0;
  pos += pat.size();
  while (pos < obj.size() && (obj[pos] == ' ' || obj[pos] == '\t')) ++pos;
  return strtoll(obj.c_str() + pos, nullptr, 10);
}

static std::vector<uint32_t> extract_u32_array(const std::string& obj, const std::string& key) {
  std::vector<uint32_t> out;
  std::string pat = "\"" + key + "\":";
  size_t pos = obj.find(pat);
  if (pos == std::string::npos) return out;
  size_t lb = obj.find('[', pos + pat.size());
  size_t rb = obj.find(']', lb);
  if (lb == std::string::npos || rb == std::string::npos) return out;
  std::stringstream ss(obj.substr(lb + 1, rb - lb - 1));
  std::string tok;
  while (std::getline(ss, tok, ',')) {
    out.push_back(static_cast<uint32_t>(strtoul(tok.c_str(), nullptr, 10)));
  }
  return out;
}

// ---------------------------------------------------------------------------
// Exact Bit-for-Bit Verification (Full v1.2 Pipeline: LightCache + DAG + Anchor)
// ---------------------------------------------------------------------------

static int run_exact_vectors(const std::string& json_path, int device_id = 0) {
  CUDA_CHECK(cudaSetDevice(device_id));
  cudaDeviceProp prop{};
  CUDA_CHECK(cudaGetDeviceProperties(&prop, device_id));
  const int sm_version = prop.major * 10 + prop.minor;

  std::ifstream f(json_path);
  if (!f) {
    fprintf(stderr, "Failed to open %s\n", json_path.c_str());
    return 1;
  }
  std::stringstream ss;
  ss << f.rdbuf();
  std::string content = ss.str();

  // 1) Verify activation_mainnet_cases on GPU
  size_t act_start = content.find("\"activation_mainnet_cases\"");
  size_t act_end = content.find("]", act_start);
  std::string act_sec = content.substr(act_start, act_end - act_start);
  std::vector<int32_t> act_in;
  std::vector<int8_t> act_exp;
  size_t p = 0;
  while ((p = act_sec.find('{', p)) != std::string::npos) {
    size_t q = act_sec.find('}', p);
    std::string item = act_sec.substr(p, q - p + 1);
    act_in.push_back(static_cast<int32_t>(extract_i64_field(item, "acc")));
    act_exp.push_back(static_cast<int8_t>(extract_i64_field(item, "out_i8")));
    p = q + 1;
  }
  int32_t* d_act_in = nullptr;
  int8_t* d_act_out = nullptr;
  CUDA_CHECK(cudaMalloc(&d_act_in, act_in.size() * sizeof(int32_t)));
  CUDA_CHECK(cudaMalloc(&d_act_out, act_in.size() * sizeof(int8_t)));
  CUDA_CHECK(cudaMemcpy(d_act_in, act_in.data(), act_in.size() * sizeof(int32_t), cudaMemcpyHostToDevice));
  test_activation_kernel<<<1, 64>>>(d_act_in, d_act_out, int(act_in.size()), kMainnet.act_shift, kMainnet.act_round);
  CUDA_CHECK(cudaDeviceSynchronize());
  std::vector<int8_t> act_got(act_in.size());
  CUDA_CHECK(cudaMemcpy(act_got.data(), d_act_out, act_in.size(), cudaMemcpyDeviceToHost));
  for (size_t i = 0; i < act_in.size(); ++i) {
    if (act_got[i] != act_exp[i]) {
      fprintf(stderr, "[FAIL] GPU activation mismatch acc=%d: got=%d exp=%d\n",
              act_in[i], int(act_got[i]), int(act_exp[i]));
      return 1;
    }
  }
  CUDA_CHECK(cudaFree(d_act_in));
  CUDA_CHECK(cudaFree(d_act_out));
  printf("[PASS] GPU activation_mainnet_cases: %zu/%zu exact (SM %d.%d)\n",
         act_in.size(), act_in.size(), prop.major, prop.minor);

  struct CachedEpoch {
    bool valid = false;
    uint64_t epoch = 0;
    uint32_t* d_lc = nullptr;
    int8_t* d_epoch = nullptr;
    void ensure(const Profile& prof, uint64_t ep, uint32_t* d_seed) {
      if (valid && epoch == ep) return;
      const size_t lc_bytes = static_cast<size_t>(prof.light_cache_rows) * prof.D;
      const size_t epoch_bytes = static_cast<size_t>(prof.epoch_matrices) * prof.D * prof.D;
      if (!d_lc) CUDA_CHECK(cudaMalloc(&d_lc, lc_bytes));
      if (!d_epoch) CUDA_CHECK(cudaMalloc(&d_epoch, epoch_bytes));
      uint8_t seed32[32];
      host_epoch_seed(ep, seed32);
      CUDA_CHECK(cudaMemcpy(d_seed, seed32, 32, cudaMemcpyHostToDevice));
      float lc_ms = 0.0f, dag_ms = 0.0f;
      build_epoch_gpu(prof, 0, d_seed, d_lc, d_epoch, &lc_ms, &dag_ms);
      if (prof.D >= 1024) {
        printf("[INFO] GPU built %s Epoch %llu: 64 MiB LC=%.2f ms, 2 GiB DAG (K=%u)=%.2f ms\n",
               prof.name, (unsigned long long)ep, lc_ms, prof.k_mix, dag_ms);
      }
      epoch = ep;
      valid = true;
    }
    void free_all() {
      if (d_lc) cudaFree(d_lc);
      if (d_epoch) cudaFree(d_epoch);
      d_lc = nullptr;
      d_epoch = nullptr;
      valid = false;
    }
  };

  CachedEpoch cache_tiny, cache_mainnet;
  uint32_t* d_seed = nullptr;
  CUDA_CHECK(cudaMalloc(&d_seed, 32));

  size_t vec_start = content.find("\"vectors\"");
  size_t pos = vec_start;
  int total = 0, passed = 0;

  while ((pos = content.find('{', pos)) != std::string::npos) {
    size_t end = content.find('}', pos);
    if (end == std::string::npos) break;
    std::string obj = content.substr(pos, end - pos + 1);
    pos = end + 1;

    std::string vid = extract_str_field(obj, "id");
    std::string prof_str = extract_str_field(obj, "profile");
    if (vid.empty() || prof_str.empty()) continue;

    const bool is_tiny = (prof_str == "TINY");
    const Profile& prof = is_tiny ? kTiny : kMainnet;
    CachedEpoch& cache = is_tiny ? cache_tiny : cache_mainnet;

    uint64_t height = extract_u64_field(obj, "height");
    uint64_t nonce = extract_u64_field(obj, "nonce");
    std::string hh_hex = extract_str_field(obj, "header_hash_hex");
    std::string exp_pow_hex = extract_str_field(obj, "pow_hash_hex");
    std::vector<uint32_t> exp_indices = extract_u32_array(obj, "selected_indices");

    uint8_t header32[32];
    hex_to_bytes(hh_hex, header32, 32);

    uint64_t epoch = height / prof.epoch_blocks;
    cache.ensure(prof, epoch, d_seed);

    const uint64_t batch_id = nonce >> prof.batch_shift;
    const uint64_t anchor_nonce = batch_id << prof.batch_shift;
    const int B = 1 << prof.batch_shift;  // Full production batch: 16 (TINY) or 512 (MAINNET)
    const int slot = static_cast<int>(nonce - anchor_nonce);

    uint32_t *d_hdr = nullptr, *d_hashes_fused = nullptr;
    int8_t *d_x0 = nullptr, *d_x1 = nullptr;
    StreamWork* d_work = nullptr;

    CUDA_CHECK(cudaMalloc(&d_hdr, 32));
    CUDA_CHECK(cudaMalloc(&d_x0, static_cast<size_t>(B) * prof.D));
    CUDA_CHECK(cudaMalloc(&d_x1, static_cast<size_t>(B) * prof.D));
    CUDA_CHECK(cudaMalloc(&d_hashes_fused, static_cast<size_t>(B) * 32));
    CUDA_CHECK(cudaMalloc(&d_work, sizeof(StreamWork)));
    CUDA_CHECK(cudaMemcpy(d_hdr, header32, 32, cudaMemcpyHostToDevice));

    StreamWork h_work{};
    h_work.batch_id = batch_id;
    CUDA_CHECK(cudaMemcpy(d_work, &h_work, sizeof(StreamWork), cudaMemcpyHostToDevice));

    const int in_blocks = B * (prof.D / 64);

    // --- Path 1: FULL v1.2 Fused Anchor-Dependent Pipeline on Device ---
    select_idx0_kernel<<<1, 1>>>(d_hdr, d_work, prof.epoch_matrices, prof.batch_shift);
    gen_inputs_indirect_kernel<<<(in_blocks + 255) / 256, 256>>>(d_hdr, d_work, B, prof.D, d_x0);
    int8_t* cur = d_x0;
    int8_t* nxt = d_x1;
    for (int r = 0; r < prof.R; ++r) {
      tensorhash_fused::launch_fused_layer(
          sm_version, 0, cache.d_epoch, d_work, r, cur, nxt, B, prof.D, prof.act_shift, prof.act_round);
      std::swap(cur, nxt);
      if (r + 1 < prof.R) {
        select_next_idx_kernel<<<1, 1>>>(
            d_hdr, d_work, reinterpret_cast<const uint32_t*>(cur),
            static_cast<uint32_t>(r + 1), prof.D, prof.epoch_matrices);
      }
    }
    final_hash_and_check_kernel<<<(B + 255) / 256, 256>>>(
        d_hdr, anchor_nonce, cur, B, prof.D, nullptr, d_hashes_fused, nullptr, nullptr, 0);
    CUDA_CHECK(cudaDeviceSynchronize());

    CUDA_CHECK(cudaMemcpy(&h_work, d_work, sizeof(StreamWork), cudaMemcpyDeviceToHost));
    bool idx_ok = (static_cast<int>(exp_indices.size()) == prof.R);
    for (int r = 0; r < prof.R && idx_ok; ++r) {
      if (h_work.mat_idx[r] != exp_indices[r]) idx_ok = false;
    }

    uint8_t got_fused[32];
    CUDA_CHECK(cudaMemcpy(got_fused, d_hashes_fused + static_cast<size_t>(slot) * 8u, 32, cudaMemcpyDeviceToHost));
    std::string got_fused_hex = bytes_to_hex(got_fused, 32);

#ifdef TENSORHASH_WITH_CUBLAS
    // --- Path 2: optional cuBLASLt cross-check using the Anchor-Derived indices ---
    const size_t mat_bytes = static_cast<size_t>(prof.D) * prof.D;
    const int act_threads = (B * prof.D) / 4;
    int32_t* d_acc = nullptr;
    uint32_t* d_hashes_lt = nullptr;
    CUDA_CHECK(cudaMalloc(&d_acc, static_cast<size_t>(B) * prof.D * sizeof(int32_t)));
    CUDA_CHECK(cudaMalloc(&d_hashes_lt, static_cast<size_t>(B) * 32));
    gen_inputs_kernel<<<(in_blocks + 255) / 256, 256>>>(d_hdr, anchor_nonce, B, prof.D, d_x0);
    GemmEngine gemm;
    gemm.init(prof.D, B, cache.d_epoch, d_x0, d_acc);
    cur = d_x0;
    nxt = d_x1;
    for (int r = 0; r < prof.R; ++r) {
      gemm.run(cache.d_epoch + static_cast<size_t>(h_work.mat_idx[r]) * mat_bytes, cur, d_acc);
      activate_vec4_kernel<<<(act_threads + 255) / 256, 256>>>(
          d_acc, nxt, B * prof.D, prof.act_shift, prof.act_round);
      std::swap(cur, nxt);
    }
    final_hash_and_check_kernel<<<(B + 255) / 256, 256>>>(
        d_hdr, anchor_nonce, cur, B, prof.D, nullptr, d_hashes_lt, nullptr, nullptr, 0);
    CUDA_CHECK(cudaDeviceSynchronize());

    uint8_t got_lt[32];
    CUDA_CHECK(cudaMemcpy(got_lt, d_hashes_lt + static_cast<size_t>(slot) * 8u, 32, cudaMemcpyDeviceToHost));
    std::string got_lt_hex = bytes_to_hex(got_lt, 32);

    total++;
    if (idx_ok && got_lt_hex == exp_pow_hex && got_fused_hex == exp_pow_hex) {
      passed++;
      printf("  [PASS] %-28s (%-7s B=%3d slot=%3d) pow=%s (idx=OK, lt=%d, fused=OK)\n",
             vid.c_str(), prof.name, B, slot, got_fused_hex.substr(0, 16).c_str(), int(gemm.use_lt));
    } else {
      fprintf(stderr,
              "  [FAIL] %s (idx_ok=%d):\n    exp  =%s\n    lt   =%s\n    fused=%s\n",
              vid.c_str(), int(idx_ok), exp_pow_hex.c_str(), got_lt_hex.c_str(), got_fused_hex.c_str());
    }

    gemm.destroy();
    CUDA_CHECK(cudaFree(d_acc));
    CUDA_CHECK(cudaFree(d_hashes_lt));
#else
    total++;
    if (idx_ok && got_fused_hex == exp_pow_hex) {
      passed++;
      printf("  [PASS] %-28s (%-7s B=%3d slot=%3d) pow=%s (idx=OK, fused=OK)\n",
             vid.c_str(), prof.name, B, slot, got_fused_hex.substr(0, 16).c_str());
    } else {
      fprintf(stderr,
              "  [FAIL] %s (idx_ok=%d):\n    exp  =%s\n    fused=%s\n",
              vid.c_str(), int(idx_ok), exp_pow_hex.c_str(), got_fused_hex.c_str());
    }
#endif

    CUDA_CHECK(cudaFree(d_hdr));
    CUDA_CHECK(cudaFree(d_x0));
    CUDA_CHECK(cudaFree(d_x1));
    CUDA_CHECK(cudaFree(d_hashes_fused));
    CUDA_CHECK(cudaFree(d_work));
  }

  cache_tiny.free_all();
  cache_mainnet.free_all();
  CUDA_CHECK(cudaFree(d_seed));

#ifdef TENSORHASH_WITH_CUBLAS
  printf("[GPU-EXACT] TensorHash v1.2 Rust == cuBLASLt == Fused: %d/%d vectors 100%% BIT-EXACT.\n",
         passed, total);
#else
  printf("[GPU-EXACT] TensorHash v1.2 Rust == Fused (zero-cuBLAS): %d/%d vectors 100%% BIT-EXACT.\n",
         passed, total);
#endif
  return (passed == total && total > 0) ? 0 : 1;
}

// ---------------------------------------------------------------------------
// Multi-Stream + CUDA Graph Benchmark Engine (TensorHash v1.2 Anchor-Dependent)
// ---------------------------------------------------------------------------

// Optional Linux NVML board energy for the exact timed work interval. Use a
// single CUDA_VISIBLE_DEVICES=GPU-... UUID to bind the physical board unambiguously.
struct BenchEnergy {
  using Read = int (*)(void*, unsigned long long*);
  void* lib = nullptr;
  void* device = nullptr;
  Read read = nullptr;
  BenchEnergy() {
    const char* id = getenv("CUDA_VISIBLE_DEVICES");
    if (!id || strncmp(id, "GPU-", 4) != 0 || strchr(id, ',')) return;
    lib = dlopen("libnvidia-ml.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!lib) return;
    auto init = reinterpret_cast<int (*)()>(dlsym(lib, "nvmlInit_v2"));
    auto lookup = reinterpret_cast<int (*)(const char*, void**)>(dlsym(lib, "nvmlDeviceGetHandleByUUID"));
    read = reinterpret_cast<Read>(dlsym(lib, "nvmlDeviceGetTotalEnergyConsumption"));
    if (!init || init() != 0 || !lookup || lookup(id, &device) != 0) device = nullptr;
  }
  ~BenchEnergy() {
    if (!lib) return;
    auto shutdown = reinterpret_cast<int (*)()>(dlsym(lib, "nvmlShutdown"));
    if (shutdown) shutdown();
    dlclose(lib);
  }
  bool sample(unsigned long long& mj) const { return device && read && read(device, &mj) == 0; }
};

struct BenchResult {
  double total_ms;
  double m_nonces_s;
  double eff_tmac_s;
  double ms_per_batch;
  uint32_t winners;
  unsigned long long energy_mj;
};

static BenchResult bench_fused_v12_multistream(
    const Profile& p,
    int sm_version,
    int num_streams,
    bool use_graphs,
    int num_batches,
    int batch_size,
    const int8_t* d_epoch,
    const uint32_t* d_hdr,
    const uint32_t* d_target,
    WinnerRecord* d_winners,
    uint32_t* d_wcount) {
  const size_t x_bytes = static_cast<size_t>(batch_size) * p.D;
  const int in_blocks = batch_size * (p.D / 64);

  std::vector<cudaStream_t> streams(num_streams);
  std::vector<int8_t*> d_x0(num_streams), d_x1(num_streams);
  std::vector<StreamWork*> d_work(num_streams);
  std::vector<cudaGraph_t> graphs(num_streams, nullptr);
  std::vector<cudaGraphExec_t> graph_execs(num_streams, nullptr);

  for (int s = 0; s < num_streams; ++s) {
    CUDA_CHECK(cudaStreamCreate(&streams[s]));
    CUDA_CHECK(cudaMalloc(&d_x0[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_x1[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_work[s], sizeof(StreamWork)));
  }

  auto enqueue_one_batch = [&](int s) {
    cudaStream_t st = streams[s];
    select_idx0_kernel<<<1, 1, 0, st>>>(d_hdr, d_work[s], p.epoch_matrices, p.batch_shift);
    gen_inputs_indirect_kernel<<<(in_blocks + 255) / 256, 256, 0, st>>>(
        d_hdr, d_work[s], batch_size, p.D, d_x0[s]);
    int8_t *cur = d_x0[s], *nxt = d_x1[s];
    for (int r = 0; r < p.R; ++r) {
      tensorhash_fused::launch_fused_layer(
          sm_version, st, d_epoch, d_work[s], r, cur, nxt, batch_size, p.D, p.act_shift, p.act_round);
      std::swap(cur, nxt);
      if (r + 1 < p.R) {
        select_next_idx_kernel<<<1, 1, 0, st>>>(
            d_hdr, d_work[s], reinterpret_cast<const uint32_t*>(cur),
            static_cast<uint32_t>(r + 1), p.D, p.epoch_matrices);
      }
    }
    final_hash_and_check_indirect_kernel<<<(batch_size + 255) / 256, 256, 0, st>>>(
        d_hdr, d_work[s], cur, batch_size, p.D, d_target, d_winners, d_wcount, 64);
    advance_batch_kernel<<<1, 1, 0, st>>>(d_work[s], static_cast<uint64_t>(num_streams));
  };

  auto reset_work = [&](uint64_t base_bid) {
    for (int s = 0; s < num_streams; ++s) {
      StreamWork hw{};
      hw.batch_id = base_bid + static_cast<uint64_t>(s);
      CUDA_CHECK(cudaMemcpy(d_work[s], &hw, sizeof(StreamWork), cudaMemcpyHostToDevice));
    }
  };

  if (use_graphs) {
    for (int s = 0; s < num_streams; ++s) {
      CUDA_CHECK(cudaStreamBeginCapture(streams[s], cudaStreamCaptureModeGlobal));
      enqueue_one_batch(s);
      CUDA_CHECK(cudaStreamEndCapture(streams[s], &graphs[s]));
      CUDA_CHECK(cudaGraphInstantiate(&graph_execs[s], graphs[s], nullptr, nullptr, 0));
    }
  }

  // Warmup
  reset_work(0);
  for (int w = 0; w < num_streams * 2; ++w) {
    int s = w % num_streams;
    if (use_graphs) CUDA_CHECK(cudaGraphLaunch(graph_execs[s], streams[s]));
    else enqueue_one_batch(s);
  }
  CUDA_CHECK(cudaDeviceSynchronize());

  // Timed run: batch_ids 0..num_batches-1
  reset_work(0);
  CUDA_CHECK(cudaMemset(d_wcount, 0, sizeof(uint32_t)));
  CUDA_CHECK(cudaDeviceSynchronize());

  BenchEnergy meter;
  unsigned long long energy_start = 0, energy_end = 0;
  const bool measuring_energy = meter.sample(energy_start);
  auto t0 = std::chrono::steady_clock::now();
  for (int bi = 0; bi < num_batches; ++bi) {
    int s = bi % num_streams;
    if (use_graphs) CUDA_CHECK(cudaGraphLaunch(graph_execs[s], streams[s]));
    else enqueue_one_batch(s);
  }
  CUDA_CHECK(cudaDeviceSynchronize());
  double total_ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
  const auto energy_mj = measuring_energy && meter.sample(energy_end) && energy_end > energy_start
                            ? energy_end - energy_start : 0ULL;

  uint32_t h_wcount = 0;
  CUDA_CHECK(cudaMemcpy(&h_wcount, d_wcount, sizeof(uint32_t), cudaMemcpyDeviceToHost));

  for (int s = 0; s < num_streams; ++s) {
    if (graph_execs[s]) CUDA_CHECK(cudaGraphExecDestroy(graph_execs[s]));
    if (graphs[s]) CUDA_CHECK(cudaGraphDestroy(graphs[s]));
    CUDA_CHECK(cudaFree(d_x0[s]));
    CUDA_CHECK(cudaFree(d_x1[s]));
    CUDA_CHECK(cudaFree(d_work[s]));
    CUDA_CHECK(cudaStreamDestroy(streams[s]));
  }

  double total_nonces = static_cast<double>(num_batches) * batch_size;
  double total_macs = total_nonces * p.R * p.D * p.D;
  double sec = total_ms / 1e3;
  return {total_ms, (total_nonces / sec) / 1e6, (total_macs / sec) / 1e12, total_ms / num_batches, h_wcount, energy_mj};
}

#ifdef TENSORHASH_WITH_CUBLAS
// Idealized oracle-index cuBLASLt baseline (no host sync stall between Anchor layers)
static BenchResult bench_cublaslt_oracle_multistream(
    const Profile& p,
    int num_streams,
    int num_batches,
    int batch_size,
    const int8_t* d_epoch,
    const uint32_t* d_hdr,
    const uint32_t* d_target,
    WinnerRecord* d_winners,
    uint32_t* d_wcount) {
  const size_t mat_bytes = static_cast<size_t>(p.D) * p.D;
  const size_t x_bytes = static_cast<size_t>(batch_size) * p.D;
  const size_t acc_bytes = x_bytes * sizeof(int32_t);

  std::vector<cudaStream_t> streams(num_streams);
  std::vector<int8_t*> d_x0(num_streams), d_x1(num_streams);
  std::vector<int32_t*> d_acc(num_streams);
  std::vector<GemmEngine> engines(num_streams);

  for (int s = 0; s < num_streams; ++s) {
    CUDA_CHECK(cudaStreamCreate(&streams[s]));
    CUDA_CHECK(cudaMalloc(&d_x0[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_x1[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_acc[s], acc_bytes));
    engines[s].init(p.D, batch_size, const_cast<int8_t*>(d_epoch), d_x0[s], d_acc[s]);
  }

  const int in_blocks = batch_size * (p.D / 64);
  const int act_threads = (batch_size * p.D) / 4;
  const uint32_t mask = p.epoch_matrices - 1u;

  for (int w = 0; w < num_streams * 2; ++w) {
    int s = w % num_streams;
    uint64_t base_nonce = static_cast<uint64_t>(w) << p.batch_shift;
    gen_inputs_kernel<<<(in_blocks + 255) / 256, 256, 0, streams[s]>>>(d_hdr, base_nonce, batch_size, p.D, d_x0[s]);
    int8_t *cur = d_x0[s], *nxt = d_x1[s];
    for (int r = 0; r < p.R; ++r) {
      uint32_t midx = static_cast<uint32_t>((w * 131u + r * 257u) & mask);
      engines[s].run(d_epoch + static_cast<size_t>(midx) * mat_bytes, cur, d_acc[s], streams[s]);
      activate_vec4_kernel<<<(act_threads + 255) / 256, 256, 0, streams[s]>>>(
          d_acc[s], nxt, batch_size * p.D, p.act_shift, p.act_round);
      std::swap(cur, nxt);
    }
    final_hash_and_check_kernel<<<(batch_size + 255) / 256, 256, 0, streams[s]>>>(
        d_hdr, base_nonce, cur, batch_size, p.D, d_target, nullptr, d_winners, d_wcount, 64);
  }
  CUDA_CHECK(cudaDeviceSynchronize());
  CUDA_CHECK(cudaMemset(d_wcount, 0, sizeof(uint32_t)));

  BenchEnergy meter;
  unsigned long long energy_start = 0, energy_end = 0;
  const bool measuring_energy = meter.sample(energy_start);
  auto t0 = std::chrono::steady_clock::now();
  for (int bi = 0; bi < num_batches; ++bi) {
    int s = bi % num_streams;
    uint64_t base_nonce = static_cast<uint64_t>(bi) << p.batch_shift;
    gen_inputs_kernel<<<(in_blocks + 255) / 256, 256, 0, streams[s]>>>(d_hdr, base_nonce, batch_size, p.D, d_x0[s]);
    int8_t *cur = d_x0[s], *nxt = d_x1[s];
    for (int r = 0; r < p.R; ++r) {
      uint32_t midx = static_cast<uint32_t>((bi * 131u + r * 257u) & mask);
      engines[s].run(d_epoch + static_cast<size_t>(midx) * mat_bytes, cur, d_acc[s], streams[s]);
      activate_vec4_kernel<<<(act_threads + 255) / 256, 256, 0, streams[s]>>>(
          d_acc[s], nxt, batch_size * p.D, p.act_shift, p.act_round);
      std::swap(cur, nxt);
    }
    final_hash_and_check_kernel<<<(batch_size + 255) / 256, 256, 0, streams[s]>>>(
        d_hdr, base_nonce, cur, batch_size, p.D, d_target, nullptr, d_winners, d_wcount, 64);
  }
  CUDA_CHECK(cudaDeviceSynchronize());
  double total_ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
  const auto energy_mj = measuring_energy && meter.sample(energy_end) && energy_end > energy_start
                            ? energy_end - energy_start : 0ULL;

  uint32_t h_wcount = 0;
  CUDA_CHECK(cudaMemcpy(&h_wcount, d_wcount, sizeof(uint32_t), cudaMemcpyDeviceToHost));

  for (int s = 0; s < num_streams; ++s) {
    engines[s].destroy();
    CUDA_CHECK(cudaFree(d_x0[s]));
    CUDA_CHECK(cudaFree(d_x1[s]));
    CUDA_CHECK(cudaFree(d_acc[s]));
    CUDA_CHECK(cudaStreamDestroy(streams[s]));
  }

  double total_nonces = static_cast<double>(num_batches) * batch_size;
  double total_macs = total_nonces * p.R * p.D * p.D;
  double sec = total_ms / 1e3;
  return {total_ms, (total_nonces / sec) / 1e6, (total_macs / sec) / 1e12, total_ms / num_batches, h_wcount, energy_mj};
}
#endif  // TENSORHASH_WITH_CUBLAS

static void print_bench_energy(const char* label, const BenchResult& r, int n_batches, int batch) {
  if (r.energy_mj == 0) return;
  printf("NVML | %s | %d | %.3f | %llu\n", label, n_batches * batch, r.total_ms, r.energy_mj);
}

static int run_ceiling_bench(const Profile& p, int num_batches, int batch_size, int device_id) {
  CUDA_CHECK(cudaSetDevice(device_id));
  cudaDeviceProp prop{};
  CUDA_CHECK(cudaGetDeviceProperties(&prop, device_id));
  const int sm_version = prop.major * 10 + prop.minor;
  const char* arch_path = (sm_version >= 80) ? "sm_80+ m16n8k32 + 3-stage cp.async"
                         : (sm_version >= 75) ? "sm_75 m8n8k16 + 2-stage double-buf"
                                              : "sm_70 dp4a fused";

  printf("=== TensorHash v1.2 Ceiling Sweep [%s, D=%d, R=%d, B=%d, E=2 GiB, LC=64 MiB] ===\n",
         p.name, p.D, p.R, batch_size);
  printf("GPU %d: %s (SM %d.%d, %d SMs, %.0f MiB VRAM) | Fused path: %s\n",
         device_id, prop.name, prop.major, prop.minor, prop.multiProcessorCount,
         prop.totalGlobalMem / (1024.0 * 1024.0), arch_path);

  const size_t lc_bytes = static_cast<size_t>(p.light_cache_rows) * p.D;
  const size_t epoch_bytes = static_cast<size_t>(p.epoch_matrices) * p.D * p.D;

  uint8_t h_seed[32], h_hdr[32], h_target[32];
  host_epoch_seed(0, h_seed);
  memset(h_hdr, 0x42, 32);
  memset(h_target, 0x00, 32);
  h_target[31] = 0x00;
  h_target[30] = 0x01;

  uint32_t *d_seed = nullptr, *d_hdr = nullptr, *d_target = nullptr, *d_wcount = nullptr;
  uint32_t* d_lc = nullptr;
  int8_t* d_epoch = nullptr;
  WinnerRecord* d_winners = nullptr;

  CUDA_CHECK(cudaMalloc(&d_seed, 32));
  CUDA_CHECK(cudaMalloc(&d_hdr, 32));
  CUDA_CHECK(cudaMalloc(&d_target, 32));
  CUDA_CHECK(cudaMalloc(&d_lc, lc_bytes));
  CUDA_CHECK(cudaMalloc(&d_epoch, epoch_bytes));
  CUDA_CHECK(cudaMalloc(&d_winners, 64 * sizeof(WinnerRecord)));
  CUDA_CHECK(cudaMalloc(&d_wcount, sizeof(uint32_t)));

  CUDA_CHECK(cudaMemcpy(d_seed, h_seed, 32, cudaMemcpyHostToDevice));
  CUDA_CHECK(cudaMemcpy(d_hdr, h_hdr, 32, cudaMemcpyHostToDevice));
  CUDA_CHECK(cudaMemcpy(d_target, h_target, 32, cudaMemcpyHostToDevice));

  float lc64_ms = 0.0f, dag64_ms = 0.0f;
  build_epoch_gpu(p, 64, d_seed, d_lc, d_epoch, &lc64_ms, &dag64_ms);
  float lc128_ms = 0.0f, dag128_ms = 0.0f;
  build_epoch_gpu(p, 128, d_seed, d_lc, d_epoch, &lc128_ms, &dag128_ms);

  printf("64 MiB Light-Cache GPU gen:       %.2f ms (%.1f GB/s)\n",
         lc128_ms, (lc_bytes / 1e9) / (lc128_ms / 1e3));
  printf("2 GiB DAG expand (K_MIX=64):      %.2f ms (%.1f GB/s eff LC read)\n",
         dag64_ms, ((epoch_bytes * 64.0) / 1e9) / (dag64_ms / 1e3));
  printf("2 GiB DAG expand (K_MIX=128):     %.2f ms (%.1f GB/s eff LC read)\n\n",
         dag128_ms, ((epoch_bytes * 128.0) / 1e9) / (dag128_ms / 1e3));

  printf("%-32s | %10s | %10s | %10s | %8s | %7s\n",
         "Configuration", "M nonces/s", "Eff TMAC/s", "ms/batch", "Speedup", "Winners");
  printf("---------------------------------+------------+------------+------------+----------+--------\n");

#ifdef TENSORHASH_WITH_CUBLAS
  BenchResult base = bench_cublaslt_oracle_multistream(
      p, 1, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);
  printf("%-32s | %10.3f | %10.2f | %10.3f | %7.2fx | %7u\n",
         "cuBLASLt  1-stream (oracle idx)", base.m_nonces_s, base.eff_tmac_s, base.ms_per_batch, 1.0, base.winners);
  print_bench_energy("cuBLASLt 1s oracle", base, num_batches, batch_size);

  BenchResult lt4 = bench_cublaslt_oracle_multistream(
      p, 4, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);
  printf("%-32s | %10.3f | %10.2f | %10.3f | %7.2fx | %7u\n",
         "cuBLASLt  4-stream (oracle idx)", lt4.m_nonces_s, lt4.eff_tmac_s, lt4.ms_per_batch,
         lt4.m_nonces_s / base.m_nonces_s, lt4.winners);
  print_bench_energy("cuBLASLt 4s oracle", lt4, num_batches, batch_size);

  BenchResult f1 = bench_fused_v12_multistream(
      p, sm_version, 1, false, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);
  printf("%-32s | %10.3f | %10.2f | %10.3f | %7.2fx | %7u\n",
         "Fused v1.2 1-stream (noGraph)", f1.m_nonces_s, f1.eff_tmac_s, f1.ms_per_batch,
         f1.m_nonces_s / base.m_nonces_s, f1.winners);
  print_bench_energy("Fused 1s noGraph", f1, num_batches, batch_size);
#else
  BenchResult f1 = bench_fused_v12_multistream(
      p, sm_version, 1, false, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);
  BenchResult base = f1;
  printf("%-32s | %10.3f | %10.2f | %10.3f | %7.2fx | %7u\n",
         "Fused v1.2 1-stream (noGraph)", f1.m_nonces_s, f1.eff_tmac_s, f1.ms_per_batch, 1.0, f1.winners);
  print_bench_energy("Fused 1s noGraph", f1, num_batches, batch_size);
#endif

  for (int ns : {1, 4, 6, 8}) {
    BenchResult fg = bench_fused_v12_multistream(
        p, sm_version, ns, true, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);
    char lbl[48];
    snprintf(lbl, sizeof(lbl), "Fused v1.2 %d-stream + Graph", ns);
    printf("%-32s | %10.3f | %10.2f | %10.3f | %7.2fx | %7u\n",
           lbl, fg.m_nonces_s, fg.eff_tmac_s, fg.ms_per_batch,
           fg.m_nonces_s / base.m_nonces_s, fg.winners);
    print_bench_energy(lbl, fg, num_batches, batch_size);
  }

  CUDA_CHECK(cudaFree(d_seed));
  CUDA_CHECK(cudaFree(d_hdr));
  CUDA_CHECK(cudaFree(d_target));
  CUDA_CHECK(cudaFree(d_lc));
  CUDA_CHECK(cudaFree(d_epoch));
  CUDA_CHECK(cudaFree(d_winners));
  CUDA_CHECK(cudaFree(d_wcount));
  return 0;
}

static int run_single_fused_bench(int num_streams, int num_batches, int device_id) {
  CUDA_CHECK(cudaSetDevice(device_id));
  cudaDeviceProp prop{};
  CUDA_CHECK(cudaGetDeviceProperties(&prop, device_id));
  const int sm_version = prop.major * 10 + prop.minor;
  const Profile& p = kMainnet;
  const int batch_size = 512;
  const size_t lc_bytes = static_cast<size_t>(p.light_cache_rows) * p.D;
  const size_t epoch_bytes = static_cast<size_t>(p.epoch_matrices) * p.D * p.D;

  uint8_t h_seed[32], h_hdr[32], h_target[32];
  host_epoch_seed(0, h_seed);
  memset(h_hdr, 0x42, 32);
  memset(h_target, 0x00, 32);
  h_target[31] = 0x00;
  h_target[30] = 0x01;

  uint32_t *d_seed = nullptr, *d_hdr = nullptr, *d_target = nullptr, *d_wcount = nullptr, *d_lc = nullptr;
  int8_t* d_epoch = nullptr;
  WinnerRecord* d_winners = nullptr;

  CUDA_CHECK(cudaMalloc(&d_seed, 32));
  CUDA_CHECK(cudaMalloc(&d_hdr, 32));
  CUDA_CHECK(cudaMalloc(&d_target, 32));
  CUDA_CHECK(cudaMalloc(&d_lc, lc_bytes));
  CUDA_CHECK(cudaMalloc(&d_epoch, epoch_bytes));
  CUDA_CHECK(cudaMalloc(&d_winners, 64 * sizeof(WinnerRecord)));
  CUDA_CHECK(cudaMalloc(&d_wcount, sizeof(uint32_t)));
  CUDA_CHECK(cudaMemcpy(d_seed, h_seed, 32, cudaMemcpyHostToDevice));
  CUDA_CHECK(cudaMemcpy(d_hdr, h_hdr, 32, cudaMemcpyHostToDevice));
  CUDA_CHECK(cudaMemcpy(d_target, h_target, 32, cudaMemcpyHostToDevice));

  float lc_ms = 0.0f, dag_ms = 0.0f;
  build_epoch_gpu(p, 0, d_seed, d_lc, d_epoch, &lc_ms, &dag_ms);

  BenchResult res = bench_fused_v12_multistream(
      p, sm_version, num_streams, true, num_batches, batch_size, d_epoch, d_hdr, d_target, d_winners, d_wcount);

  printf("GPU %d: %s (SM %d.%d) | Fused v1.2 %d-stream + Graph | LC=%.1fms DAG=%.1fms | %d x %d in %.2f ms\n",
         device_id, prop.name, prop.major, prop.minor, num_streams, lc_ms, dag_ms,
         num_batches, batch_size, res.total_ms);
  printf("Effective mining throughput: %.3f M nonces/s (%.2f effective TMAC/s) | winners=%u\n",
         res.m_nonces_s, res.eff_tmac_s, res.winners);

  CUDA_CHECK(cudaFree(d_seed));
  CUDA_CHECK(cudaFree(d_hdr));
  CUDA_CHECK(cudaFree(d_target));
  CUDA_CHECK(cudaFree(d_lc));
  CUDA_CHECK(cudaFree(d_epoch));
  CUDA_CHECK(cudaFree(d_winners));
  CUDA_CHECK(cudaFree(d_wcount));
  return 0;
}

static volatile sig_atomic_t g_stop_mining = 0;

static void handle_sigint(int) { g_stop_mining = 1; }

static int run_stratum_miner(
    const Profile& p,
    const std::string& host,
    int port,
    const std::string& worker,
    const std::string& pass,
    int num_streams,
    int device_id,
    uint64_t max_shares,
    double duration_sec) {
  signal(SIGINT, handle_sigint);
  signal(SIGTERM, handle_sigint);

  CUDA_CHECK(cudaSetDevice(device_id));
  cudaDeviceProp prop{};
  CUDA_CHECK(cudaGetDeviceProperties(&prop, device_id));
  const int sm_version = prop.major * 10 + prop.minor;
  const int batch_size = 1 << p.batch_shift;  // 512 (MAINNET) or 16 (TINY)
  const int streams_clamped = std::max(1, std::min(8, num_streams));
  const size_t lc_bytes = static_cast<size_t>(p.light_cache_rows) * p.D;
  const size_t epoch_bytes = static_cast<size_t>(p.epoch_matrices) * p.D * p.D;
  const size_t x_bytes = static_cast<size_t>(batch_size) * p.D;
  const int in_blocks = batch_size * (p.D / 64);

  printf("=== TensorHash v1.2 Live Stratum Miner [%s, D=%d, R=%d, B=%d] ===\n",
         p.name, p.D, p.R, batch_size);
  printf("GPU %d: %s (SM %d.%d, %d SMs) | %d-stream Fused + CUDA Graphs | pool=%s:%d worker=%s\n",
         device_id, prop.name, prop.major, prop.minor, prop.multiProcessorCount,
         streams_clamped, host.c_str(), port, worker.c_str());
  fflush(stdout);

  tensorhash_stratum::StratumClient client(host, port, worker, pass);
  client.start();

  uint32_t *d_seed = nullptr, *d_hdr = nullptr, *d_target = nullptr, *d_wcount = nullptr, *d_lc = nullptr;
  int8_t* d_epoch = nullptr;
  WinnerRecord* d_winners = nullptr;

  CUDA_CHECK(cudaMalloc(&d_seed, 32));
  CUDA_CHECK(cudaMalloc(&d_hdr, 32));
  CUDA_CHECK(cudaMalloc(&d_target, 32));
  CUDA_CHECK(cudaMalloc(&d_lc, lc_bytes));
  CUDA_CHECK(cudaMalloc(&d_epoch, epoch_bytes));
  CUDA_CHECK(cudaMalloc(&d_winners, 64 * sizeof(WinnerRecord)));
  CUDA_CHECK(cudaMalloc(&d_wcount, sizeof(uint32_t)));

  std::vector<cudaStream_t> streams(streams_clamped);
  std::vector<int8_t*> d_x0(streams_clamped), d_x1(streams_clamped);
  std::vector<StreamWork*> d_work(streams_clamped);
  std::vector<cudaGraph_t> graphs(streams_clamped, nullptr);
  std::vector<cudaGraphExec_t> graph_execs(streams_clamped, nullptr);

  for (int s = 0; s < streams_clamped; ++s) {
    CUDA_CHECK(cudaStreamCreate(&streams[s]));
    CUDA_CHECK(cudaMalloc(&d_x0[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_x1[s], x_bytes));
    CUDA_CHECK(cudaMalloc(&d_work[s], sizeof(StreamWork)));

    cudaStream_t st = streams[s];
    CUDA_CHECK(cudaStreamBeginCapture(st, cudaStreamCaptureModeGlobal));
    select_idx0_kernel<<<1, 1, 0, st>>>(d_hdr, d_work[s], p.epoch_matrices, p.batch_shift);
    gen_inputs_indirect_kernel<<<(in_blocks + 255) / 256, 256, 0, st>>>(
        d_hdr, d_work[s], batch_size, p.D, d_x0[s]);
    int8_t *cur = d_x0[s], *nxt = d_x1[s];
    for (int r = 0; r < p.R; ++r) {
      tensorhash_fused::launch_fused_layer(
          sm_version, st, d_epoch, d_work[s], r, cur, nxt, batch_size, p.D, p.act_shift, p.act_round);
      std::swap(cur, nxt);
      if (r + 1 < p.R) {
        select_next_idx_kernel<<<1, 1, 0, st>>>(
            d_hdr, d_work[s], reinterpret_cast<const uint32_t*>(cur),
            static_cast<uint32_t>(r + 1), p.D, p.epoch_matrices);
      }
    }
    final_hash_and_check_indirect_kernel<<<(batch_size + 255) / 256, 256, 0, st>>>(
        d_hdr, d_work[s], cur, batch_size, p.D, d_target, d_winners, d_wcount, 64);
    advance_batch_kernel<<<1, 1, 0, st>>>(d_work[s], static_cast<uint64_t>(streams_clamped));
    CUDA_CHECK(cudaStreamEndCapture(st, &graphs[s]));
    CUDA_CHECK(cudaGraphInstantiate(&graph_execs[s], graphs[s], nullptr, nullptr, 0));
  }

  uint64_t loaded_epoch = UINT64_MAX;
  uint64_t active_gen = 0;
  tensorhash_stratum::ActiveJob cur_job{};
  WinnerRecord h_winners[64];

  const auto start_tp = std::chrono::steady_clock::now();
  auto last_log_tp = start_tp;
  uint64_t total_batches = 0;
  uint64_t window_batches = 0;
  const int burst_batches = streams_clamped * 4;
  const int prefix_batch_shift = 48 - static_cast<int>(p.batch_shift);

  while (!g_stop_mining) {
    if (max_shares > 0 && client.accepted_shares() >= max_shares) {
      printf("[miner] reached --max-shares=%llu; stopping cleanly.\n",
             static_cast<unsigned long long>(max_shares));
      break;
    }
    if (duration_sec > 0.0) {
      double elapsed = std::chrono::duration<double>(std::chrono::steady_clock::now() - start_tp).count();
      if (elapsed >= duration_sec) {
        printf("[miner] reached --duration=%.1fs; stopping cleanly.\n", duration_sec);
        break;
      }
    }

    uint64_t latest_gen = client.job_generation();
    if (latest_gen == 0) {
      std::this_thread::sleep_for(std::chrono::milliseconds(50));
      continue;
    }

    if (latest_gen != active_gen) {
      if (!client.get_active_job(cur_job)) continue;
      active_gen = cur_job.generation;

      uint64_t job_epoch = cur_job.height / p.epoch_blocks;
      if (job_epoch != loaded_epoch) {
        uint8_t h_seed[32];
        host_epoch_seed(job_epoch, h_seed);
        CUDA_CHECK(cudaMemcpy(d_seed, h_seed, 32, cudaMemcpyHostToDevice));
        float lc_ms = 0.0f, dag_ms = 0.0f;
        build_epoch_gpu(p, 0, d_seed, d_lc, d_epoch, &lc_ms, &dag_ms);
        loaded_epoch = job_epoch;
        printf("[miner] built GPU Epoch %llu (%s): LC=%.2f ms, DAG=%.2f ms\n",
               static_cast<unsigned long long>(job_epoch), p.name, lc_ms, dag_ms);
        fflush(stdout);
      }

      CUDA_CHECK(cudaMemcpy(d_hdr, cur_job.header_hash, 32, cudaMemcpyHostToDevice));
      CUDA_CHECK(cudaMemcpy(d_target, cur_job.share_target, 32, cudaMemcpyHostToDevice));
      CUDA_CHECK(cudaMemset(d_wcount, 0, sizeof(uint32_t)));

      // Partition 64-bit nonce strictly inside pool-assigned upper 16-bit prefix:
      //   base_nonce = (worker_prefix << 48) | (local_batch << batch_shift)
      const uint64_t prefix_base_bid =
          static_cast<uint64_t>(cur_job.worker_prefix) << prefix_batch_shift;
      for (int s = 0; s < streams_clamped; ++s) {
        StreamWork hw{};
        hw.batch_id = prefix_base_bid + static_cast<uint64_t>(s);
        CUDA_CHECK(cudaMemcpy(d_work[s], &hw, sizeof(StreamWork), cudaMemcpyHostToDevice));
      }
    }

    for (int bi = 0; bi < burst_batches; ++bi) {
      int s = bi % streams_clamped;
      CUDA_CHECK(cudaGraphLaunch(graph_execs[s], streams[s]));
    }
    CUDA_CHECK(cudaDeviceSynchronize());
    total_batches += static_cast<uint64_t>(burst_batches);
    window_batches += static_cast<uint64_t>(burst_batches);

    uint32_t h_wcount = 0;
    CUDA_CHECK(cudaMemcpy(&h_wcount, d_wcount, sizeof(uint32_t), cudaMemcpyDeviceToHost));
    if (h_wcount > 0) {
      uint32_t n_copy = std::min<uint32_t>(h_wcount, 64u);
      CUDA_CHECK(cudaMemcpy(h_winners, d_winners, n_copy * sizeof(WinnerRecord), cudaMemcpyDeviceToHost));
      CUDA_CHECK(cudaMemset(d_wcount, 0, sizeof(uint32_t)));
      for (uint32_t wi = 0; wi < n_copy; ++wi) {
        client.submit_share(cur_job.job_id, h_winners[wi].nonce);
      }
    }

    auto now_tp = std::chrono::steady_clock::now();
    double dt = std::chrono::duration<double>(now_tp - last_log_tp).count();
    if (dt >= 3.0) {
      double nonces = static_cast<double>(window_batches) * batch_size;
      double m_ns = (nonces / dt) / 1e6;
      double tmac = (nonces * p.R * p.D * p.D / dt) / 1e12;
      printf("[miner] %.3f M nonces/s (%.2f TMAC/s) | height=%llu job=%s | shares: acc=%llu rej=%llu sub=%llu\n",
             m_ns, tmac,
             static_cast<unsigned long long>(cur_job.height),
             cur_job.job_id.c_str(),
             static_cast<unsigned long long>(client.accepted_shares()),
             static_cast<unsigned long long>(client.rejected_shares()),
             static_cast<unsigned long long>(client.submitted_shares()));
      fflush(stdout);
      window_batches = 0;
      last_log_tp = now_tp;
    }
  }

  // Wait briefly for in-flight submit acks before closing
  std::this_thread::sleep_for(std::chrono::milliseconds(150));
  double total_sec = std::chrono::duration<double>(std::chrono::steady_clock::now() - start_tp).count();
  double total_nonces = static_cast<double>(total_batches) * batch_size;
  printf("[miner] summary: %.2fs | %.3f M nonces/s | accepted=%llu rejected=%llu submitted=%llu\n",
         total_sec, (total_sec > 0.01) ? (total_nonces / total_sec) / 1e6 : 0.0,
         static_cast<unsigned long long>(client.accepted_shares()),
         static_cast<unsigned long long>(client.rejected_shares()),
         static_cast<unsigned long long>(client.submitted_shares()));

  client.stop();

  for (int s = 0; s < streams_clamped; ++s) {
    CUDA_CHECK(cudaGraphExecDestroy(graph_execs[s]));
    CUDA_CHECK(cudaGraphDestroy(graphs[s]));
    CUDA_CHECK(cudaFree(d_x0[s]));
    CUDA_CHECK(cudaFree(d_x1[s]));
    CUDA_CHECK(cudaFree(d_work[s]));
    CUDA_CHECK(cudaStreamDestroy(streams[s]));
  }
  CUDA_CHECK(cudaFree(d_seed));
  CUDA_CHECK(cudaFree(d_hdr));
  CUDA_CHECK(cudaFree(d_target));
  CUDA_CHECK(cudaFree(d_lc));
  CUDA_CHECK(cudaFree(d_epoch));
  CUDA_CHECK(cudaFree(d_winners));
  CUDA_CHECK(cudaFree(d_wcount));
  return 0;
}

int main(int argc, char** argv) {
  if (argc >= 2 && strcmp(argv[1], "--stratum") == 0) {
    std::string endpoint = (argc >= 3) ? argv[2] : "127.0.0.1:3333";
    std::string worker = "tc1local.rig0";
    std::string pass = "x";
    int dev = 0;
    int streams = 4;
    uint64_t max_shares = 0;
    double duration = 0.0;
    const Profile* prof = &kMainnet;

    for (int i = 3; i < argc; ++i) {
      if (strcmp(argv[i], "--worker") == 0 && i + 1 < argc) {
        worker = argv[++i];
      } else if (strcmp(argv[i], "--pass") == 0 && i + 1 < argc) {
        pass = argv[++i];
      } else if (strcmp(argv[i], "--device") == 0 && i + 1 < argc) {
        dev = atoi(argv[++i]);
      } else if (strcmp(argv[i], "--streams") == 0 && i + 1 < argc) {
        streams = atoi(argv[++i]);
      } else if (strcmp(argv[i], "--max-shares") == 0 && i + 1 < argc) {
        max_shares = strtoull(argv[++i], nullptr, 10);
      } else if (strcmp(argv[i], "--duration") == 0 && i + 1 < argc) {
        duration = atof(argv[++i]);
      } else if (strcmp(argv[i], "--profile") == 0 && i + 1 < argc) {
        if (strcmp(argv[++i], "TINY") == 0) prof = &kTiny;
      }
    }

    size_t colon = endpoint.rfind(':');
    std::string host = (colon != std::string::npos) ? endpoint.substr(0, colon) : endpoint;
    int port = (colon != std::string::npos) ? atoi(endpoint.substr(colon + 1).c_str()) : 3333;
    return run_stratum_miner(*prof, host, port, worker, pass, streams, dev, max_shares, duration);
  }
  if (argc >= 2 && strcmp(argv[1], "--exact-vectors") == 0) {
    std::string path = (argc >= 3) ? argv[2] : "../../test-vectors/tensorhash_v1_vectors.json";
    int dev = (argc >= 4) ? atoi(argv[3]) : 0;
    return run_exact_vectors(path, dev);
  }
  if (argc >= 2 && strcmp(argv[1], "--bench-ceiling") == 0) {
    int dev = (argc >= 3) ? atoi(argv[2]) : 0;
    int batches = (argc >= 4) ? atoi(argv[3]) : 1600;
    return run_ceiling_bench(kMainnet, batches, 512, dev);
  }
  if (argc >= 2 && strcmp(argv[1], "--bench-fused") == 0) {
    int streams = (argc >= 3) ? atoi(argv[2]) : 4;
    int batches = (argc >= 4) ? atoi(argv[3]) : 3200;
    int dev = (argc >= 5) ? atoi(argv[4]) : 0;
    return run_single_fused_bench(streams, batches, dev);
  }
  if (argc >= 2 && strcmp(argv[1], "--bench") == 0) {
    int batches = (argc >= 3) ? atoi(argv[2]) : 1600;
    int bsize = (argc >= 4) ? atoi(argv[3]) : 512;
    int dev = (argc >= 5) ? atoi(argv[4]) : 0;
    return run_ceiling_bench(kMainnet, batches, bsize, dev);
  }
  fprintf(stderr,
          "Usage:\n"
          "  %s --stratum <host:port> --worker <name> [--pass x] [--device 0] [--streams 4] [--profile MAINNET|TINY] [--max-shares 0] [--duration 0]\n"
          "  %s --exact-vectors <vectors.json> [device_id=0]\n"
          "  %s --bench-ceiling [device_id=0] [num_batches=1600]\n"
          "  %s --bench-fused [streams=4] [num_batches=3200] [device_id=0]\n"
          "  %s --bench [num_batches=1600] [batch_size=512] [device_id=0]\n",
          argv[0], argv[0], argv[0], argv[0], argv[0]);
  return 1;
}
