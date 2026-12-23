# TensorCash — Fair Launch Tokenomics, Consensus Parameters & Execution Roadmap

**Single Source of Truth:** [`docs/TESTNET0_PARAMS.json`](TESTNET0_PARAMS.json) (`target_block_time_secs = 15`, `TensorHash v1.2`, `ASERT tau = 1800s`), enforced at compile/test time by `crates/tensorhash/src/network_params.rs`.

## 1. Fair Launch Principles & Explicit Fee Separation

- **Premine:** `0%` (Genesis block `height == 0` mints `0` atomic units).
- **ICO / Private Sale / VC Allocation:** `0%`.
- **Genesis Distribution:** 100% mined via public `TensorHash v1.2` PoW starting from a publicly announced UTC genesis timestamp after an open Testnet-0.
- **Explicit Fee Separation (Three Distinct Items):**
  1. **Reference Miner Dev Fee:** **`0%`** (open-source `MIT OR Apache-2.0`, zero-dependency Fused INT8 CUDA kernel).
  2. **Mining Pool Fee:** Set independently by each third-party pool operator.
  3. **Protocol Dev Fund (Stepped Sunset at First Halving):**
     - **Year 1 (`blocks 1 ..= 2,102,400`):** **`7.50%`** (`750` bps = `3 / 40`)
     - **Year 2 (`blocks 2,102,401 ..= 4,204,800`):** **`6.25%`** (`625` bps = `1 / 16`)
     - **Year 3 (`blocks 4,204,801 ..= 6,307,200`):** **`5.00%`** (`500` bps = `1 / 20`)
     - **Year 4+ (`height >= 6,307,201`):** hard-coded to **`0.00%`** permanently in consensus (`~6.24%` effective average across Years 1–3).

---

## 2. Consensus Emission Schedule (Frozen at `T = 15s` — 3-Year Halving + Tail)

Implemented deterministically in `crates/tensorhash/src/emission.rs` (`u64/u128` atomic units, `1 TNC = 100_000_000` units, zero floating point):

- **Block Time:** **`T = 15 seconds`** (`5,760` blocks/day, `2,102,400` blocks/year).
- **14-Day Linear Slow-Start (Blocks `1 ..= 80,640`):**
  - Block subsidy ramps linearly from **10% (`1.0 TNC`)** at block `1` to **100% (`10.0 TNC`)** at block `80,640`.
  - Mitigates Day-1 rented GPU farm instamining (while equal access still depends on public advance source/binary releases, announced genesis time, and independent pools).
- **3-Year Halving Schedule + Perpetual Tail Emission:**
  - Halving interval: **`6,307,200` blocks** (`3.0` years at `15s`).
  - Era 0 (`1 ..= 6,307,200`, Years 0–3): `10.0 TNC` / block (~`21.02M TNC/yr`, minus slow-start offset in Days 1–14)
  - Era 1 (Years 3–6): `5.0 TNC` / block (~`10.51M TNC/yr`)
  - Era 2 (Years 6–9): `2.5 TNC` / block (~`5.26M TNC/yr`)
  - Era 3 (Years 9–12): `1.25 TNC` / block (~`2.63M TNC/yr`)
  - Era 4 (Years 12–15): `0.625 TNC` / block (~`1.31M TNC/yr`)
  - Era 5+ (Year 15+): **`0.5 TNC` / block perpetual tail floor** (~`1.05M TNC/yr`).
- **Stepped Protocol Dev Fund Sunset (`Blocks 1 ..= 6,307,200`, Years 1–3):**
  - Routed on-chain to a published transparent 2-of-3 multisig address with public `txid`/deliverable reporting: `7.50%` (Year 1, `~1.55M TNC`), `6.25%` (Year 2, `1.314M TNC`), `5.00%` (Year 3, `1.051M TNC`, total `~3.915M TNC` over 3 years); hard-coded **`0%`** starting at block `6,307,201` (first halving).

---

## 3. Difficulty Adjustment & Fork Choice (Frozen from M0.3 Audit)

### 3.1 Difficulty Adjustment (`crates/tensorhash/src/asert.rs`)
- **Consensus DAA:** Deterministic integer **`ASERT` (`aserti3-2d`, `T = 15s`, `tau = 1800s`, `MAX_FUTURE_DRIFT_SECS = 60`)**.
- `lwma.rs` is retained only as a legacy simulator/local-devnet reference; M0.3 (`docs/M0_3_CONSENSUS_REPORT.md`) demonstrated `LWMA-1` collapses under `-30s/+60s` sawtooth timestamp manipulation and `100×` farm swings.

### 3.2 Consensus Fork Choice vs Operational Reorg Alerts
- **L1 Fork Choice:** Pure Nakamoto **heaviest cumulative chainwork** (deterministic, arrival-order independent, partition-safe).
- **NO Hard 100-Block Finality Rule:** Aligned with **`Zebra v8.0.1`**, whose **`1000`-block** state storage is a **local rollback window**, *not* consensus finality. We do not claim 51% resistance as a proven protocol guarantee.
- **Operational Guardrails:** Real-time reorg alerts (`> 6` hidden / `> 12` reorg) and RPC deposit-pause telemetry for exchanges. `reorg_guard.rs` remains disabled outside simulator experiments.
- **Ironwood Cap at `15s`:** `MAX_IRONWOOD_ACTIONS_PER_BLOCK = 128` (Orchard cap: zero) (`~109 MB/day` worst-case compact sync at `15s`, strictly below Zcash ZIP-218's `169 MB/day`).

---

## 4. Phased Execution Roadmap (Audit-Aligned Gates)

| Milestone | Scope | Exit Gate (Empirical) |
|---|---|---|
| **M0.1–M0.3 (Done)** | `TensorHash v1.2` (`D=1024, R=8, B=512, EPOCH_BLOCKS=16384, LC=64 MiB, K_MIX=128`, Anchor-Dependent) + `ASERT (15s, tau=1800s)` + `M0.2`/`M0.3` reports + zero-spill Fused CUDA miner. | `9/9` Rust==Python==CUDA bit-exact; `0 B` stack / `0/0` spills on `sm_70/75/86/89`; `16.61 TMAC/s` V100 ceiling. |
| **Release Gate 1 (Bench Release)** | Freeze `docs/TESTNET0_PARAMS.json` (`15s`), add `LICENSE-MIT` / `SECURITY.md`, clean Git tag, re-run sanitized `v1.2` `--exact-vectors` + `--bench-ceiling` + NVML watts on CMP 50HX / RTX 3080 / 4060 Ti / 4070 / V100. | Reproducible GPU PoW workbench release with sanitized logs and no unverified L1 claims. |
| **M0.4 (P0)** | Canonical TensorHash Header Codec (`BlockID != pow_hash`, zero unused bytes), Rust==Python ASERT cross-test, and formal design spec (or explicit exclusion) for optional shielded emergency pause. | Zero malleability, 100% Rust==Python ASERT parity. |
| **M1 (Pool Hardening + CUDA Stratum)** | Add Stratum client mode to CUDA miner; harden `pool_main.rs` (TCP line/connection/queue caps, read/write timeouts, decoupled broadcast channels, auth policy, node RPC work source, restart-safe share accounting, TLS). | Zero P0 pool DoS vectors; live GPU shares verified over Stratum. |
| **M2 (Zebra v8.0.1 Fork + Local Regtest)** | Pin exact upstream `Zebra v8.0.1` commit + `Cargo.lock` (M2.0 done), minimal consensus diff (`v1.2` PoW + `ASERT 15s` + `128` Ironwood actions cap + stepped `emission.rs`), full `node -> pool -> GPU -> block -> wallet` regtest + RSS/IBD/reorg/restore metrics. | Multi-node regtest passes partition, restart, epoch rollover (`16383 -> 16384`), wallet backup/restore & resync. |
| **M3 (Public Testnet-0)** | Reproducible GitHub Actions CI + signed `SHA256SUMS`, `>= 2` independent third-party node/pool operators running from docs alone, adversarial PoW/consensus bounty. | `>= 2` independent operators, zero consensus splits, documented hardware/RSS measurements. |
| **M4 (Mainnet Fair Launch)** | Announced genesis timestamp + live Bitcoin block commitment, independent review of integrated Zebra diff, AMD ROCm/WMMA support. | Stable Mainnet operations; any L2 AI compute remains an independent external project. |
