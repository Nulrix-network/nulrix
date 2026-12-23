#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
export PATH="$HOME/.cargo/bin:$PATH"

echo "=== [1/2] Rust Consensus Unit Tests (PoW + LWMA-1 + ASERT + Emission + ReorgGuard) ==="
(
  cd "$ROOT/crates/tensorhash"
  RUSTFLAGS="-C target-cpu=native" cargo test --release
)

echo "=== [2/2] Milestone M0.3 Consensus, DAA, Propagation & Partition Simulator ==="
python3 "$ROOT/scripts/m0_3_consensus_sim.py" --save-report

echo "=== M0.3 CONSENSUS AUDIT COMPLETE ==="
