# M3.1 — Testnet-0 RC1 validation

**Local release candidate verified on 2026-12-20 UTC. Not a public launch or HiveOS certification.** Builds and tests used local caches, `--offline --locked`, and loopback RPC/P2P. The worktree copies of both `Cargo.lock` files kept their original SHA-256. No push.

## Builds and live validation

- Zebra `tensorhash_pow`: **3/3**. Rebuilt release `zebrad` with the checkpoint and bootstrap fixes; release `tensorcash_regtest_tx` and its Ironwood V7 `selftest` passed. TensorHash release: **34/34** (27 unit + 7 spec), including parameter parity, with `-C target-cpu=native`. The V100 run used the existing release CUDA executable.
- **T1 PASS:** accepted Testnet-0 genesis `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20`, timestamp `1797796800` (20:00:00 UTC), 116-byte header and `bits=1e00ffff`. Live block-1 template carried V7 coinbase outputs of 7,500,000 and 92,500,000 zat. T2's node log confirms NU8 activation at height 1.
- **T2 PASS:** live `sendrawtransaction` rejected a serialized V6 transaction with 2 Orchard actions using consensus error `-25`; ZIP 218 limits the next block to 0 Orchard actions. Neither decoding nor disabled mempool caused the refusal.
- **T3 PASS:** Regtest `TNC\xff` vs Testnet-0 `TNC\x02`: 0/0 peers; Regtest's attempted handshake logged a network-magic mismatch.
- **T4 PASS:** physical Tesla V100-SXM2-32GB, 4 streams, TensorHash `Params::MAINNET` with 2,048 MiB epoch-0 DAG and 64 MiB light cache. In 60.15 s the miner averaged 1.734 M nonces/s. The pool recorded 196 accepted, 0 rejected/stale/duplicate shares, and 21 blocks found/submitted/accepted/on-chain (0 rejected or orphaned); verifier mean 15.696 ms, share difficulty 524,288. T2 had one peer and converged to T1's exact tip at height 21: `b35fcccded194d8a1e7d973dc92bef1d2a75f3921a28d6b8c737e6f4a377362d`. Block 1 (`6f22efb560d616fda7462a0e26b0c122cd20335d6a58fcaacb63a4f5612d266e`) was linked to the V100 worker's pool submission and verified over P2P: 116-byte header, `bits=1e00ffff`, V7 coinbase, 7,500,000 zat to `tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL` and 92,500,000 zat to `tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F`. The configured ASERT anchor is 16,777,216; the pool's integer difficulty from the compact wire target is 16,777,472 (slightly stricter). Later blocks follow ASERT. Observed node `VmHWM`: T1 **2,317,160 KiB**; T2 **2,320,316 KiB**. This is a single-epoch live run, not a two-epoch memory test.
- **M2.3 S1–S3 PASS**, exit 0: V7 and Ironwood confirmed across peers, reorg 117 → 127 in **6.24 s**, clean IBD to 127 in **2.07 s**, with Ironwood recovery verified.

The initial run failed P2P convergence when the two same-IP test scenarios shared T1's inbound connection history. The final run restarts the loopback listener at height 0 between the negative and positive handshakes, keeps normal P2P limits and PoW checks, and requires a successful T2 handshake before mining. Evidence: `tmp/m3.1-bootstrap-0xndRGKA/testnet-final/m3_1_report.json`, companion miner/node/pool logs, and `tmp/m3.1-bootstrap-0xndRGKA/regtest/m2_3_report.json`.

## Package and source replay

`dist/tensorcash-testnet0-linux-x86_64/SHA256SUMS` covers 16 files; all 16 verified. Binary entries (these match the tested release artifacts):

```text
259f05d102530d123ee440006a6bbfcaaa98284584b4236050df6fa1f49f5315  bin/tensorcash_pool
1636f24fb6eae5c6c6b6b4ff24a1441b090e62a7c130857aa91efde370de461e  bin/tensorhash_cli
e1bfb1c64c10bb0fdafdc488392cafb1972f2aa21e5cbee5f0baf42977684148  bin/tensorhash_miner
b3f21ed08725511e86042caa2a1d5c5d2a1ef6deeb6b2434a35f598ef72e1796  bin/zebrad
```

`node/tensorcash-zebra-v8.0.1.patch` contains 34 paths, including both new Rust source files and the existing Zebra lockfile delta. Exact replay from `ffb797028f9559fe330ee87f40d23068174cd834` in a separate Git index produced tree `fc79b000e29a97918d59ed11ebbdb577bc504561`, identical to the capture index. Zebra's live index was unchanged.

## Before public Testnet-0

- Provision a domain and 2–3 VPS nodes with at least 8 GB RAM each; set up public DNS seeds and verify a clean join without the bootstrap-only RPC override.
- Measure living `zebrad` across two epochs and during a cold parallel sync. In the initial failed run, T2 logged multiple concurrent generations of the same epoch dataset; the successful short run does not bound cold-sync or two-epoch peak memory.
- Verify the miner and wrapper on the target HiveOS image. The four ELF binaries require glibc 2.34; the miner additionally links `libcublas.so.12` and `libcublasLt.so.12`. Review safe handling of flight-sheet configuration before public distribution.
- Independently audit the fork diff. Remaining nonblocking build diagnostics: the TensorHash manifest's missing workspace `[lints]` inheritance and future incompatibility of `proc-macro-error2 v2.0.1`.

## RC2 — epoch cache single-flight and pre-eviction (2026-12-21 UTC)

- Zebra `tensorhash_pow`: **4/4**, including `epoch_cache_single_flight_and_pre_eviction`. The test checks eight concurrent callers sharing a single allocation, LRU eviction and cache reuse. Release `zebrad` built with `--offline --locked`; no new warnings in `tensorhash_pow.rs`, and neither lockfile changed.
- **T1–T4 PASS**, exit 0. Genesis unchanged: `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20`. T1 served the V7 template; Orchard was rejected by live RPC (`-25`); cross-network connections were 0/0. In 45.15 s on the V100 (`MAINNET`, 2 GiB DAG), 3 blocks were accepted and on-chain; T2 synced over one `TNC\x02` connection to the same height-3 tip and verified the 116-byte block-1 header, V7 coinbase and both payouts.
- Epoch-0 DAG generations: **T1: 1** (`node_t1_t4.log`); **cold T2: 1** (`node_t2.log`). `VmHWM`: **2,315,560 KiB** (T1), **2,318,016 KiB** (T2). Pool: **7,739 accepted shares**, **0 rejected/stale/duplicate**, **3/3** block submissions on-chain, **0 rejected/orphaned**, mean verification **5.149 ms**. These are pool snapshot counters, not the miner's own final acknowledgment counters.
- Block 1 retained `1e00ffff` (pool difficulty 16,777,472); subsequent templates in this run reported `200f0f0f` (17). The share rate from this run is not a like-for-like comparison with RC1.
- Package `dist/tensorcash-testnet0-linux-x86_64`: SHA-256 **16/16**. New `bin/zebrad`: `aa7dafed2bc2eef935654bc2ce3200d56345519a0b94d033a9620cf49c5a2b10`. Package metadata identifies RC2; the chain parameters are unchanged.
- Zebra patch replay from `ffb797028f9559fe330ee87f40d23068174cd834` reproduced tree `d1712a9696e08e9289d309a7c83a5422e43e3356` exactly (34 paths). The only source delta against the RC1 fork snapshot is `zebra-consensus/src/block/tensorhash_pow.rs`. Evidence: `tmp/m3.1-rc2-JlWEdemo/`.

**Limit:** this live run covered epoch 0 only. Pre-eviction releases the cache's reference before allocating the replacement, but in-flight `Arc` holders can keep an evicted DAG alive. The two-entry cache capacity is not a demonstrated hard bound on process RAM at rollover; a live multi-epoch measurement remains open. The existing Cargo manifest and future-compatibility warnings, public-launch prerequisites and HiveOS validation remain open.

## RC3 — zero-cuBLAS, clean jobs, and live four-epoch memory (2026-12-21 UTC)

- Offline/locked builds passed. TensorHash **34/34**, bin build without warnings; Zebra **4/4**, no new warnings in final builds. Existing Cargo lint inheritance and `proc-macro-error2` future-compatibility warnings remain. Both lockfiles were unchanged.
- Zero-cuBLAS release miner: no cuBLAS/cuBLASLt dynamic dependencies; `ptxas` stack and spills all zero on `sm_70/75/86/89`; V100 vectors **9/9 bit-exact**. The miner SHA matches the prior HiveOS `.238` run (`tmp/m32-lan-rig-2NIgS3mX/report.json`): glibc 2.35, zero unresolved libraries, RTX 4070 at **5.849 M nonces/s** for **120.15 s**, **9/9** main-chain blocks, Forge/watchdog and all four GPUs restored, accepted increased and no new Xid. This is prior evidence for the identical miner ELF, not an RC3 pool LAN retest; RC3 used no farm SSH.
- **Live memory PASS** with real 2 GiB `Params::MAINNET` DAGs and the Regtest-only `TENSORCASH_REGTEST_EPOCH_BLOCKS=4` override. Testnet-0 and Mainnet ignore the override and keep 16,384 blocks per epoch. Node A sequential rollover:

| Epoch | Tip | VmRSS (KiB) | VmHWM (KiB) | DAG generations |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 3 | 2,255,956 | 2,320,464 | 1 |
| 1 | 7 | 4,353,768 | 4,418,536 | 1 |
| 2 | 11 | 4,355,588 | 4,420,360 | 1 |
| 3 | 15 | 4,356,116 | 4,421,312 | 1 |

  Node B cold parallel P2P IBD `0 → 15`: **13.904 s** from the post-RPC-ready convergence timer, **4,357,976 KiB VmRSS / 4,422,724 KiB VmHWM**. DAG generations in epoch order: **1/1/1/2**. Logs show epoch 3 first via gossip, then epochs 0–3 via IBD; the second epoch-3 generation was sequential. Peak was **4.216 GiB** on A and **4.218 GiB** on B. Neither reached 6 GiB in this test; this does not prove a hard cap under other schedules or workloads. Per-stage elapsed times were not captured by the harness (`null`).
- **T1–T4 PASS**, exit 0, unchanged genesis `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20` and **1/1** epoch-0 DAG on T1/T2. T4 V100 (45 s): **387 accepted, 349,631 stale/rejected, 0 duplicates**, **331/331** main-chain blocks and 0 orphans or rejected block submissions. Both tips matched at height 331. Pool and node RPC logs each recorded one successful submission per height 1–331; **0 `SKIP-SIBLING`** versus RC2's **7,726**, with only 3 blocks in that earlier run. Mean pool verification **10.909 ms**. The pool logged 331 templates with `clean=true` and 4 with `clean=false`. Old jobs are rejected earlier, but the volume of `stale_job` responses shows substantial stale-work traffic at low difficulty; miner queue/backpressure was not separately isolated or fixed in RC3. The observed block-count change is not a controlled A/B throughput estimate. Block 1 retained `1e00ffff`; subsequent templates reached difficulty 17. T1/T2 VmHWM: **2,315,864 / 2,319,336 KiB**.
- **M2.3 S1–S3 PASS**, exit 0. Reorg `117 → 127` in **6.24 s**, clean IBD `0 → 127` in **2.37 s**.
- Zebra patch: 34 paths including the existing lockfile delta and both added Rust files; replay from `ffb797028f9559fe330ee87f40d23068174cd834` reproduced `92da16dd76f3f6c765802f596dab4afd2d21dbe7` in a separate index.

Local package: `dist/tensorcash-testnet0-linux-x86_64`, SHA-256 **16/16**. The stable `SHA256SUMS` entries are listed below. The final `MANIFEST.json` checksum is recorded in the bundle only: the manifest includes the Git commit/tag, so its hash cannot be embedded in this same commit.

```text
28017e492cd59af3e51408e49c6c0837dcd1fe99889ed4f23b467bbf8fc78032  bin/tensorcash_pool
a363e42671de06fb1d36d91a00f3a8be8e715b79e9a916707df89fe22152a128  bin/tensorhash_cli
a9f593870e57bc5cada1f9e8b40403222ad105c6a7516e9511591f08ab5d98f0  bin/tensorhash_miner
3addbc9d992c3820277228109794f8b9437a14580a91f7a0778b1330160569a8  bin/zebrad
4b598fe1840c881cf271c8fc6d81dcc5ac78995547cd796162b4769edd033881  config/zebrad-testnet0-peer.toml
798bff213a026580bb4aaae0b504f7b75d6b32574cf031f6d4a9e91faae1e972  config/zebrad-testnet0.toml
e605d217503bae383d305313171e45a13d52a3a55fdafc1576b67225fe88f2b2  docs/STRATUM_PROTOCOL.md
15140fa95ed9dd5e9eb1fb76766904a671baa11df2aab238db2fb1f57eea2e4d  docs/TESTNET0_PARAMS.json
24a29c22c6393061b8b3648db6ca31fa16910cedaa35cf56b2e5d118baed80f3  docs/UPSTREAM_PIN.txt
e3a92328aa574bba50eca37349771d9278b264dc16f06f6b05c383bf56949a03  hiveos/h-config.sh
4d9ffd4501e8dbe63bc888e85021b43ce45a9173615cf1d16d5b462810b43908  hiveos/h-manifest.conf
115b99a8837d71bbcf6f7cb76c289caa8b5c654534783d47d4fe707072a9d636  hiveos/h-run.sh
4ace215118f2a59c58efbf0c7f99e8260c085a86407b47cd084b13f8fb04928a  hiveos/README-HIVEOS.md
e7ee7092a7fab2fd4d4dfd19b1fddd04d1d751a0093653f764c2a94c9b1827de  LICENSE-MIT
553ef02a6d65ea07da625bbe8a56fe3de6b0246062febddd6186046f299e08f7  SECURITY.md
```

Evidence: `tmp/m3.1-rc3-42YrLoYQ/`. Before public Testnet-0: acquire domain and 2–3 VPS; set `TESTNET_GENESIS_TIMESTAMP` for launch and revalidate the resulting genesis and artifacts; configure public DNS seeds; independently audit the fork diff. Recheck miner queue pressure and perform public-seed readiness checks before opening access.
