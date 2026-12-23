# TensorCash — System Architecture (Testnet-0 Frozen Candidate, 15s / v1.2 / ASERT)

**Working Codename:** TensorCash (`TNC` draft)
**Single Source of Truth:** [`docs/TESTNET0_PARAMS.json`](TESTNET0_PARAMS.json) and `crates/tensorhash/src/network_params.rs` (enforced by Rust unit tests).
**Current Stage:** Pre-Testnet-0 GPU PoW workbench. Rust PoW/DAA/emission crates and CUDA Tensor-Core benchmark/verifier are implemented and bit-exact verified; `Zebra` node integration (`node/`) and internet-hardened Stratum pool are planned for M2 before public Testnet-0.

---

## 1. Core Architectural Choices (Synchronized to 15-Second Testnet-0 Spec)

| Layer | Choice | Rationale & Honest Boundary |
|---|---|---|
| **L1 Node Base (M2)** | Fork of **Zcash `Zebra v8.0.1`** (Rust) with canonical TensorHash Header Codec | Integrates **Ironwood-only + V7 (NU8)** on the upstream Halo 2 stack, pure-Rust `zcash_script`, Viewing Keys, ZIP-317, and ZIP-320 TEX format. *Upstream audits do not cover our fork integration; full regtest + independent verification required before production claims.* |
| **Block Time** | **`15` seconds** (`5,760` blocks/day, `2,102,400` blocks/year) | Fast initial confirmation UX, matches all `emission.rs` height milestones (`14d` slow-start, `3y` dev-fund sunset at first halving, `3y` halvings), and keeps estimated worst-case Ironwood compact sync at `~109 MB/day` via `MAX_IRONWOOD_ACTIONS_PER_BLOCK = 128`. *(15s is target spacing, not finality.)* |
| **Difficulty (DAA)** | Integer **ASERT (`aserti3-2d`, `T=15s`, `tau=1800s`, `MAX_FUTURE_DRIFT=60s`)** | Chosen after M0.3 proved `LWMA-1` fails `-30s/+60s` sawtooth timestamp attacks and `100×` farm swings (`docs/M0_3_CONSENSUS_REPORT.md`). |
| **Fork Choice** | Pure Nakamoto **heaviest cumulative chainwork** (`Zebra v8.0.1` `1000`-block local rollback window) | Arrival-order invariant and partition-safe. No hard 100-block finality rule (`1000` blocks is local rollback storage, **not** consensus finality). Operational RPC alerts flag deep reorgs for exchanges. |
| **PoW Algorithm** | **TensorHash v1.2** (`D=1024, R=8, B=512`, `EPOCH_BLOCKS=16384` [~2.84 days], `2 GiB` DAG from `64 MiB` Light-Cache `K_MIX=128`, Anchor-Dependent unique matrix selection) | Wavefront-immune saddle point (`512 MAC/byte`), blocks BLAKE3 `batch_id` grinding and DRAM-less ASIC recomputation, `0 B` extra proof, `~3.3–3.8 ms` cached portable Rust verification (`~357 ms` GPU DAG build once per ~2.84 days). |
| **Emission** | **Fair Launch at 15s** (`0%` premine, 14-day slow-start `blocks 1..=80,640`, 3-year halving `10 -> 0.5 TNC` tail, stepped Protocol Dev Fund `7.5% -> 6.25% -> 5.0%` over Years 1–3, hard-coded `0%` at block `6,307,201`) | Deterministic integer `u64/u128` consensus schedule. Explicitly separates `0%` reference miner dev fee, independent pool fees, and the time-limited stepped Protocol Dev Fund. |
| **Privacy & Compliance (M2)** | **Ironwood-only + V7 (NU8) from Block 1** + **ZIP-317** + `MAX_IRONWOOD_ACTIONS_PER_BLOCK = 128` + **ZIP-320 TEX** + Viewing Keys | Sprout, Sapling, and Orchard disabled and bounded light-wallet sync. *(ZIP-320 defines transparent-source deposit UX; it does not guarantee exchange listings. Any optional emergency shielded pause must be formally specified with governance rules before implementation.)* |
| **Reference Miner** | **Open-Source 0% Dev Fee** CUDA (`sm_70`–`sm_89` + PTX forward-compat, zero-dependency Fused INT8 Tensor-Core GEMM + Multi-Stream + CUDA Graphs, `0 B` stack / `0/0` spills) + AMD ROCm/WMMA roadmap | Reproducible Linux CLI & future HiveOS bundle leaving closed-source dev-fee miners minimal margin. |
| **Future R&D (Out of L1 Scope)** | Separate Layer-2 AI compute experiments | Strictly decoupled from L1 PoW; Tensor-Core PoW mining itself does **not** perform useful AI inference work. |

---

## 2. Repository Structure (`projects/tensorcash`)

```text
projects/tensorcash/
├── LICENSE-MIT                         # MIT license for open-source reference code
├── SECURITY.md                         # Scope, current non-production boundaries & disclosure channel
├── docs/
│   ├── TESTNET0_PARAMS.json            # Single source of truth for Testnet-0 (15s / v1.2 / ASERT)
│   ├── ARCHITECTURE.md                 # System architecture & honest security boundaries
│   ├── M0_3_CONSENSUS_REPORT.md        # M0.3 DAA (ASERT vs LWMA) & partition simulation report
│   ├── TOKENOMICS_AND_ROADMAP.md       # 15s 3-yr halving economics & milestone exit gates
│   ├── STRATUM_PROTOCOL.md             # tensorhash-stratum/1.0 wire protocol
├── crates/
│   └── tensorhash/                     # Rust crate: v1.2 PoW, network_params, ASERT, Emission, local loopback pool
├── miner/
│   └── cuda/                           # 0% fee CUDA Tensor-Core verifier & fused multi-stream benchmark
├── node/
│   └── ZEBRA_INTEGRATION_PLAN.md       # Minimal Zebra v8.0.1 fork blueprint (M2 target)
├── scripts/                            # Independent Python oracle, M0.3 simulator, and M0/M1 checks
└── test-vectors/                       # Frozen JSON golden vectors shared by Rust / Python / CUDA
```
