#!/usr/bin/env bash
# Reproducible Linux x86_64 release packager for TensorCash Testnet-0 (M3.1).
# Packages pre-built release binaries (`zebrad`, `tensorcash_pool`, `tensorhash_miner`),
# Testnet-0 node/pool/HiveOS configs, canonical params, and SHA-256 manifest.
#
# Usage:
#   ./scripts/package_testnet0_release.sh [output_dir]

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT/dist/tensorcash-testnet0-linux-x86_64}"

ZEBRAD_BIN="$ROOT/node/zebra/target/release/zebrad"
POOL_BIN="$ROOT/crates/tensorhash/target/release/tensorcash_pool"
CLI_BIN="$ROOT/crates/tensorhash/target/release/tensorhash_cli"
MINER_BIN="$ROOT/miner/cuda/tensorhash_miner"

for bin in "$ZEBRAD_BIN" "$POOL_BIN" "$CLI_BIN" "$MINER_BIN"; do
  if [[ ! -x "$bin" ]]; then
    echo "ERROR: missing release binary: $bin" >&2
    exit 1
  fi
done

# Do not replace or delete an existing directory supplied by the caller.
if [[ -e "$OUT_DIR" || -L "$OUT_DIR" ]]; then
  echo "ERROR: output path already exists: $OUT_DIR" >&2
  exit 1
fi
mkdir -p "$OUT_DIR/bin" "$OUT_DIR/config" "$OUT_DIR/hiveos" "$OUT_DIR/docs"

cp -p "$ZEBRAD_BIN" "$OUT_DIR/bin/zebrad"
cp -p "$POOL_BIN" "$OUT_DIR/bin/tensorcash_pool"
cp -p "$CLI_BIN" "$OUT_DIR/bin/tensorhash_cli"
cp -p "$MINER_BIN" "$OUT_DIR/bin/tensorhash_miner"

cp -p "$ROOT/node/zebrad-testnet0.toml" "$OUT_DIR/config/zebrad-testnet0.toml"
cp -p "$ROOT/node/UPSTREAM_PIN.txt" "$OUT_DIR/docs/UPSTREAM_PIN.txt"
cp -p "$ROOT/docs/TESTNET0_PARAMS.json" "$OUT_DIR/docs/TESTNET0_PARAMS.json"
cp -p "$ROOT/docs/STRATUM_PROTOCOL.md" "$OUT_DIR/docs/STRATUM_PROTOCOL.md"
cp -p "$ROOT/LICENSE-MIT" "$OUT_DIR/LICENSE-MIT"
cp -p "$ROOT/SECURITY.md" "$OUT_DIR/SECURITY.md"

cat > "$OUT_DIR/config/zebrad-testnet0-peer.toml" <<'EOF'
# TensorCash Testnet-0 (`TNC\x02`) public peer / miner node configuration.
# Replace `initial_testnet_peers` with live Testnet-0 seed nodes before starting.

[network]
network = "Testnet"
listen_addr = "0.0.0.0:28233"
cache_dir = true
initial_testnet_peers = [
  # "seed1.tensorcash.org:28233",
  # "seed2.tensorcash.org:28233",
]

[state]
cache_dir = "/var/lib/tensorcash/testnet0-state"
ephemeral = false

[rpc]
listen_addr = "127.0.0.1:28232"
enable_cookie_auth = true
debug_force_finished_sync = false

[mining]
# Set your Testnet-0 transparent or Unified/Ironwood address when running a pool:
# miner_address = "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F"
extra_coinbase_data = "TensorCash-Testnet-0-Node"
EOF

cat > "$OUT_DIR/hiveos/h-manifest.conf" <<'EOF'
CUSTOM_NAME=tensorhash_miner
CUSTOM_VERSION=1.2.0-testnet0
CUSTOM_BUILD=0
CUSTOM_CONFIG_FILENAME=/hive/miners/custom/tensorhash_miner/miner.conf
CUSTOM_LOG_BASENAME=/var/log/miner/tensorhash_miner/tensorhash_miner
EOF

cat > "$OUT_DIR/hiveos/h-run.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
source /hive/miners/custom/tensorhash_miner/h-manifest.conf
source "$CUSTOM_CONFIG_FILENAME"
mkdir -p "$(dirname "$CUSTOM_LOG_BASENAME")"
exec /hive/miners/custom/tensorhash_miner/tensorhash_miner \
  --stratum "$STRATUM_URL" \
  --worker "$WORKER_NAME" \
  --streams "${STREAMS:-4}" \
  ${EXTRA_ARGS:-} 2>&1 | tee -a "${CUSTOM_LOG_BASENAME}.log"
EOF
chmod +x "$OUT_DIR/hiveos/h-run.sh"

cat > "$OUT_DIR/hiveos/h-config.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
source /hive/miners/custom/tensorhash_miner/h-manifest.conf
cat > "$CUSTOM_CONFIG_FILENAME" <<CONF
STRATUM_URL="${CUSTOM_URL}"
WORKER_NAME="${CUSTOM_TEMPLATE}"
STREAMS=4
EXTRA_ARGS="${CUSTOM_USER_CONFIG}"
CONF
EOF
chmod +x "$OUT_DIR/hiveos/h-config.sh"

cat > "$OUT_DIR/hiveos/README-HIVEOS.md" <<'EOF'
# TensorCash Testnet-0 — HiveOS Custom Miner Quick Start

- **Install:** place the contents of `hiveos/` and `bin/tensorhash_miner` together in
  `/hive/miners/custom/tensorhash_miner/`. This is a local candidate; verify it on the
  target HiveOS image before publishing. The miner needs compatible NVIDIA drivers,
  the CUDA 12 cuBLAS runtime, and glibc compatible with the supplied binary.
- **Supported CUDA architectures (built-in cubins + PTX):**
  - `sm_70` (Volta / V100) — tested on physical GPU
  - `sm_75` (Turing / CMP 50HX, RTX 20xx) — tested on physical GPU
  - `sm_86` (Ampere / RTX 30xx) — tested on physical GPU
  - `sm_89` (Ada / RTX 40xx) — tested on physical GPU
  - `compute_89` PTX JIT (Blackwell / RTX 50xx) — compiled, verify locally
- **Reference miner dev fee:** `0%` (MIT / Apache-2.0 open source).
- **Flight Sheet settings:**
  - Miner: `Custom`
  - Pool URL: `<pool-host>:3333` (use TLS tunnel/stunnel on public internet)
  - Wallet & Worker template: `%WAL%.%WORKER_NAME%`
  - Extra config arguments: optional `--streams 4` (or `--device 0`)
EOF

GIT_COMMIT="$(git -C "$ROOT" rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
GIT_TAG="$(git -C "$ROOT" describe --tags --always 2>/dev/null || echo untagged)"
RUSTC_VER="$(RUSTUP_TOOLCHAIN=stable rustc --version 2>/dev/null || rustc --version 2>/dev/null || echo unknown)"
NVCC_VER="$(/usr/local/cuda/bin/nvcc --version 2>/dev/null | tail -n 1 || echo unknown)"

cat > "$OUT_DIR/MANIFEST.json" <<EOF
{
  "project": "TensorCash",
  "network": "testnet-0",
  "magic": "544e4302",
  "git_commit": "$GIT_COMMIT",
  "git_describe": "$GIT_TAG",
  "rustc": "$RUSTC_VER",
  "nvcc": "$NVCC_VER",
  "cuda_arches_built": ["sm_70", "sm_75", "sm_86", "sm_89", "compute_89"],
  "cuda_arches_gpu_verified": ["sm_70", "sm_75", "sm_86", "sm_89"],
  "reference_miner_dev_fee_pct": 0
}
EOF

(
  cd "$OUT_DIR"
  find bin config docs hiveos LICENSE-MIT SECURITY.md MANIFEST.json -type f | sort | xargs sha256sum > SHA256SUMS
)

echo "[package] Testnet-0 release bundle ready at: $OUT_DIR"
cat "$OUT_DIR/SHA256SUMS"
