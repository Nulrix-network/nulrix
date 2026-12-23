#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

echo "=== [1/7] Rust Unit & Consensus Tests (TensorHash v1.2 + Header Codec + ASERT + Emission + Params) ==="
(
  cd "$ROOT/crates/tensorhash"
  RUSTFLAGS="-C target-cpu=native" cargo test --release
  RUSTFLAGS="-C target-cpu=native" cargo build --release --bins
)

echo "=== [2/7] Regenerate Frozen Golden Test Vectors (TensorHash v1.2 + M0.4 ASERT/Header) ==="
"$ROOT/crates/tensorhash/target/release/tensorhash_cli" --gen-vectors "$ROOT/test-vectors/tensorhash_v1_vectors.json"
"$ROOT/crates/tensorhash/target/release/tensorhash_cli" --gen-m04-vectors "$ROOT/test-vectors/asert_header_v1_2_vectors.json"

echo "=== [3/7] M0.4 Cross-Validation (Rust == Python: ASERT + Canonical Header Codec + Compact Bits) ==="
python3 "$ROOT/scripts/verify_m0_4_vectors.py" --vectors "$ROOT/test-vectors/asert_header_v1_2_vectors.json"

echo "=== [4/7] Rust CPU Verification Benchmark (v1.2: 64 MiB LC, 2 GiB DAG K_MIX=128, 1-vec & 2-vec) ==="
"$ROOT/crates/tensorhash/target/release/tensorhash_cli" --bench

echo "=== [5/7] Independent Python Oracle (Rust == Python Bit-Exact v1.2) ==="
python3 "$ROOT/scripts/tensorhash_oracle.py" --self-test --verify-vectors "$ROOT/test-vectors/tensorhash_v1_vectors.json"

echo "=== [6/7] Tokenomics (3-yr Halving) & DAA Stress Simulator ==="
python3 "$ROOT/scripts/tokenomics_lwma_sim.py"

echo "=== [7/7] CUDA Miner Build + Bit-Exact GPU Check + V100 Ceiling Sweep (v1.2) ==="
(
  cd "$ROOT/miner/cuda"
  make clean all
  CUDA_VISIBLE_DEVICES=0 ./tensorhash_miner --exact-vectors "$ROOT/test-vectors/tensorhash_v1_vectors.json"
  CUDA_VISIBLE_DEVICES=0 ./tensorhash_miner --bench-ceiling 0 1600
)

echo "=== M0–M1 FUNCTIONAL CHECKS PASSED (live Stratum restart is a separate check) ==="
