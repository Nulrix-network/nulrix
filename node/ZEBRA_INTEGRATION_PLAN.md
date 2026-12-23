# Zebra Fork Integration Blueprint (`node/`) — M2 Execution Plan (`15s` / `v1.2` / `ASERT`)

**Single Source of Truth:** [`docs/TESTNET0_PARAMS.json`](../docs/TESTNET0_PARAMS.json) (`target_block_time_secs = 15`, `TensorHash v1.2`, `ASERT tau = 1800s`, stepped Dev Fund `7.5% -> 6.25% -> 5.0% -> 0%`).
**Pinned Upstream Target:** **`ZcashFoundation/zebra` `v8.0.1`** (released Dec 16, 2026; exact commit SHA + `Cargo.lock` pinned at M2.0).

Why **`Zebra v8.0.1`** instead of older `5.2.0`:
- Includes all 2026 security fixes: Orchard/Sapling proof batch-fallback stack-overflow DoS (`GHSA-64rh-c68m-hq57`), P2P block-download stall DoS (`GHSA-65g4-c4v4-9rfq`, `GHSA-g9wm-xjq3-x3c2`), block-locator amplification (`CVE-2026-104436`, `GHSA-443G-GWGP-49X4`), and JSON-RPC `serde_json` crash (`RUSTSEC-2026-0649/0650`).
- Pure-Rust `zcash_script` verification for transparent scripts (no C++ `zcashd` script interpreter build dependency).
- Built-in operator shielded circuit breaker (`mempool.reject_shielded_pools` / `--reject-shielded-pool orchard`), matching our zero-admin-key policy in [`docs/HEADER_AND_ORCHARD_SPEC.md`](../docs/HEADER_AND_ORCHARD_SPEC.md).
- Retains the `1000`-block local rollback window (`state/v30`) and post-NU6.2+ Orchard / Halo 2 stack (`orchard >= 0.15`, `zcash_primitives 0.31`, V7 coinbase, Sapling closure).

*Audit boundary:* Upstream Zcash / Orchard audits cover upstream crates only — they do **not** automatically cover our fork integration. Full local regtest (send, confirm, restart, reorg, backup restore, resync) and independent diff review are mandatory before Testnet-0 / Mainnet privacy claims.

---

## 1. Strict Consensus Patch Boundary (4-Crate Minimal Diff)

All TensorCash PoW, header, DAA, and emission logic is imported directly from `crates/tensorhash` (local path dependency) to prevent code duplication:

### 1.1 `zebra-chain`: Canonical 116-Byte Header Codec, Network Identity & Stepped Emission
- **Canonical TensorHash Header Codec (`block/header.rs`, `block/serialize.rs`):**
  - Replace the 1487-byte Equihash header (`32 B` nonce + `1344 B` solution) with `tensorhash::header::TensorHashHeader` (`116 B` fixed, zero unused bytes, zero malleability).
  - Enforce `header_hash != block_id != pow_hash` via `TensorHashHeader::header_hash()` and `TensorHashHeader::block_id()`.
  - Enforce bijective canonical compact `bits` (`compact_to_target_canonical`).
- **Network Identity & Isolation (`parameters/network/`):**
  - Distinct P2P magic (`TNC\x01` Mainnet, `TNC\x02` Testnet-0, `TNC\xff` Regtest), P2P/RPC ports (`18233/18232`, `28233/28232`, `38233/38232`), own consensus branch IDs (`0x544E_4301` Testnet-0, `0x544E_43FF` Regtest), distinct HRPs (`tnc`/`ttnc`/`rtnc`, TEX `tncx`/`ttncx`/`rtncx`), and **zero** inherited Zcash checkpoints.
  - **Disable upstream Zcash End-of-Support (EOS) halt height** for TensorCash networks (Zebra `8.0.1` halts Zcash Mainnet after Jan 12, 2027).
- **Ironwood-Only + V7 (`NU8`) Privacy & Compact-Sync Cap:**
  - Activate `NU6.3` / `NU7` / `NU8` (Ironwood + V7 transactions & coinbase + opt-in Bonsai PQ transparent outputs) from block `1`; disable Sprout, Sapling, and legacy Orchard pools from genesis (`ORCHARD = 0`, `SAPLING = 0`, `SPROUT = 0`).
  - Keep Ironwood Turnstile accounting always enabled; enforce `IRONWOOD_BLOCK_ACTION_LIMIT = 128` and `GLOBAL_SHIELDED_BUDGET = 128` (`~109 MB/day` worst-case compact sync at `15s`).
  - Retain V7 `ZIP-317` (`1,000 zat/action`) and `ZIP-235` anti-spam burn (`60%` burned to NSM with `nsm_reissuance_is_active = false`, `40%` paid to miners) for full compatibility with unpatched `zcash_primitives 0.32.0`.
  - Keep `mempool.reject_shielded_pools` / `--reject-shielded-pool ironwood` as the operator local circuit breaker (zero on-chain admin keys).
- **Stepped Emission (`parameters/subsidy.rs`):**
  - Delegate directly to `tensorhash::emission::subsidy_split(height)`: `0%` premine, 14-day slow-start (`blocks 1..=80,640`), 3-year halving (`6,307,200` blocks, `10 -> 0.5 TNC` perpetual tail), stepped Protocol Dev Fund (`7.50%` Year 1 / `6.25%` Year 2 / `5.00%` Year 3) hard-coded to `0%` at block `6,307,201`.

### 1.2 `zebra-consensus` & `zebra-state`: TensorHash v1.2 PoW, ASERT & Fork Choice
- **Epoch Cache (`block/check/pow.rs`):**
  - Maintain an LRU cache holding the active `2 GiB` `EpochDataset` (`16,384` blocks/epoch ≈ `2.844` days at `15s`) plus the previous epoch during epoch rollovers (`~4 GiB` dataset ceiling; measure full-node peak RSS on regtest).
  - Verify PoW via `TensorHashHeader::validate_pow_cached` + timestamp bounds (`time > MTP(11)`, `time <= local_time + 60`).
  - Keep per-peer invalid-PoW rate-limiting active (verification DoS defense).
- **Difficulty Adjustment (`block/check/difficulty.rs`):**
  - Replace DigiShield with integer **ASERT (`aserti3-2d`, `T = 15s`, `tau = 1800s`)** via `tensorhash::asert::next_difficulty_asert` + `tensorhash::header::difficulty_to_compact`.
- **Fork Choice (`zebra-state`):**
  - Pure Nakamoto **heaviest cumulative chainwork** (arrival-order independent, partition-safe).
  - Retain Zebra's `1000`-block local rollback storage window (explicitly local rollback storage, **not** consensus finality).

### 1.3 `zebra-rpc` & Pool / Wallet Bridge (`pool_main.rs` + Wallet CLI)
- Expose `getblocktemplate` / `submitblock` returning canonical `TensorHashHeader` fields (`header_hash`, `bits`, `height`, `prev_block_id`, `merkle_root`, `block_commitments`, `time`) plus operational reorg telemetry (`getreorgstatus`).
- Implement `ZebraRpcWorkSource` in `crates/tensorhash/src/pool_main.rs` behind the existing `WorkSource` trait so the hardened Stratum pool pulls real block templates from `zebrad` and submits solved blocks directly via `submitblock`.
- Patch/configure compatible CLI wallet / indexer (`Zaino` / `zingo-cli` or transparent + Ironwood regtest client) for the `116`-byte header codec.

---

## 2. M2 Phased Execution Checklist & Exit Gates

| Phase | Concrete Deliverable | Exit Gate |
|---|---|---|
| **M2.0: Hygiene & Pin** | Clean Git commit of M0+M1 (excluding `tmp/`); install `clang`, `libclang-dev`, `protobuf-compiler` on the local build host; clone `ZcashFoundation/zebra` tag `v8.0.1` into `node/zebra` (recording exact commit SHA + `Cargo.lock`) and verify unmodified `cargo check --workspace` builds cleanly. | Clean `v8.0.1` baseline builds with `rustc 1.100.1`; reproducible `Cargo.lock` committed. |
| **M2.1: Consensus Diff** | Wire `crates/tensorhash` into `zebra-chain`, `zebra-consensus`, `zebra-state`, `zebra-rpc` (`116 B` header, `v1.2` PoW, `ASERT 15s`, stepped `emission.rs`, `MAX_IRONWOOD_ACTIONS_PER_BLOCK = 128`, EOS override, `Regtest` profile with `Params::TINY` option for fast CI + `Params::MAINNET` regtest). | Zebra unit/consensus tests pass; invalid non-canonical `bits`, malleable headers, and `>128` Orchard action blocks rejected. |
| **M2.2: Pool RPC Bridge** | Add `ZebraRpcWorkSource` (`--node-rpc 127.0.0.1:38232`) to `tensorcash_pool`; connect V100 `tensorhash_miner --stratum` to mine real regtest blocks into `zebrad`. | End-to-end chain `zebrad -> tensorcash_pool -> V100 GPU -> submitblock -> accepted block in zebrad` verified live. |
| **M2.3: Regtest & P1 Audit Metrics** | Multi-node local regtest (2–3 `zebrad` nodes + wallet): (1) V7 TEX + Ironwood tx send & confirm and Orchard rejection, (2) 20-block network partition & convergence, (3) node & wallet restart, backup restore & full resync, (4) epoch boundary rollover (`16383 -> 16384` / `TINY 15 -> 16`), (5) record peak RSS, `p95` verify ms, and wallet sync size/latency. | All 5 regtest scenarios pass with zero consensus split; P1 hardware/RSS numbers recorded in repo before public Testnet-0. |
