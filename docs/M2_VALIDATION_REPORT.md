# M2 validation — Zebra v8.0.1, Ironwood-only / V7 (NU8)

**2026-12-20 — local Regtest validation passed.** Public Testnet-0 and Mainnet audit are out of scope. Builds used local dependencies with `--offline --locked`; both `Cargo.lock` files were unchanged during validation. All node connections were loopback.

## Pin and verification

- **M2.0 — upstream:** `ZcashFoundation/zebra v8.0.1`, commit `ffb797028f9559fe330ee87f40d23068174cd834`; see [UPSTREAM_PIN.txt](../node/UPSTREAM_PIN.txt). The pin records the upstream lock; the existing fork lock delta is included in the patch, not regenerated.
- **M2.1 — consensus and build:** `tensorhash_pow` **2/2** (canonical 116-byte Regtest genesis and TINY PoW/header validation); `zebrad` and `tensorcash_regtest_tx` release builds passed. TensorHash standalone release tests with `-C target-cpu=native`: **34/34** (27 unit + 7 spec, including JSON/Rust parity), release binaries built with **0 warnings**. Inside the Zebra workspace, Cargo reported that the external TensorHash manifest does not inherit Zebra's `[workspace.lints]`, and reported future incompatibility in `proc-macro-error2 v2.0.1`.
- **M2.2 — live V100 / V7:** 15 s, Tesla V100-SXM2-32GB, `Params::MAINNET`, one epoch, **2 GiB DAG**. `getblockcount` **0 → 23**; block 1 had a **116-byte version-1 header** and **V7 coinbase**. Pool `mode=zebra-rpc`; `blocks_submit_ok=23`, `blocks_mainchain=node_tip_height=23`, `blocks_orphaned=blocks_rejected=0`; one accepted submission per height. **96 accepted shares**; 6 sibling candidates filtered before RPC submission. Live `zebrad` peak `VmHWM`: **2,320,460 KiB (2.213 GiB)**. Processes stopped, all ten test ports released, and ephemeral live state and journal removed.
- **M2.3 — Ironwood / V7:** offline selftest `ok`; suite exited **0** with `--skip-2epoch-bench`. **S1:** tip 107, six TINY epoch transitions, V7 coinbase and confirmed V7 TEX and Ironwood transactions, and Viewing Key recovery of **100,008,160 zat** plus memo. ZIP-235 allocation was **3,000 zat** to NSM and **2,000 zat** to the miner out of **5,000 zat**; the observed coinbase increment matched. The negative t→Orchard case was rejected by the transaction builder (`OrchardRecipient(CrossAddressDisabled)`), so this run does **not** demonstrate rejection of a serialized Orchard transaction by node RPC. **S2:** +10 vs +20 blocks after a common tip at 107; after reconnect Node A switched from its 117 fork to B's 127 tip in **6.239 s**. **S3:** Node A restored tip 127 from disk; fresh Node C reached the same tip in **2.068 s** and independently recovered the Ironwood note and memo.
- **S4 — earlier standalone measurement, not rerun:** two MAINNET datasets, 60 verification samples, `VmHWM` **4,265,200 KiB (4.068 GiB)**; p50/p95/p99 **4.816 / 5.217 / 7.855 ms**. This is the offline verifier process, **not live `zebrad`**, and predates this Ironwood/V7 run. [Local S4 JSON](../tmp/m23-final-20261220.M4JQyAWc/s4-standalone.json).

Local evidence (not versioned): [run directory](../tmp/m2-final-ironwood-v7-VrcLIdn8/), [S1–S3 JSON](../tmp/m2-final-ironwood-v7-VrcLIdn8/suite-final/m2_3_report.json), [V100 JSON](../tmp/m2-final-ironwood-v7-VrcLIdn8/live/result.json), [build and test logs](../tmp/m2-final-ironwood-v7-VrcLIdn8/).

## Reproducing the fork from an existing local upstream checkout

The outer repository tracks [the complete 25-file patch](../node/tensorcash-zebra-v8.0.1.patch), including both new Rust sources and the fork's existing lockfile delta. It does not track the nested checkout or any Git link. Applying the patch to the pinned upstream tree in a separate index produced exactly the captured fork tree (`04e666a2fdf7d6d9c91df4da44ddc0e0d6c971fb`). From a **clean** Zebra checkout at the pin, placed under `node/zebra` so the relative TensorHash dependency resolves, run from the TensorCash root:

```sh
git -C node/zebra apply --check ../tensorcash-zebra-v8.0.1.patch
git -C node/zebra apply ../tensorcash-zebra-v8.0.1.patch
(cd node/zebra && RUSTUP_TOOLCHAIN=stable cargo build --release --offline --locked --bin zebrad)
```

## Before public Testnet-0

1. Finish the isolated `TNC\x02` profile, publish and independently verify the Testnet-0 genesis and chain identifiers, and test that Regtest/Zcash peers are rejected.
2. Bring up Testnet-0 seeds and VPS nodes; validate wallet/indexer sync, branch recovery, sustained operation, and live two-epoch `zebrad` memory. Add a node-side negative test for a serialized Orchard transaction; the builder refusal is not a substitute. Review upstream-only test fixtures that still assume Zebra's original shielded limits.
3. Obtain independent review of the fork diff and consensus rules before making Mainnet security or privacy claims. This validation does not certify Bonsai interoperability or replace the audit.
