# Nulrix (`NLRX` / `tNLRX`)

**Website & Explorer:** [nulrix.org](https://nulrix.org) | [testnet.nulrix.org](https://testnet.nulrix.org)
**Repository & Releases:** [github.com/Nulrix-network/nulrix](https://github.com/Nulrix-network/nulrix) | [Node & Miner (`m3.2-testnet0`)](https://github.com/Nulrix-network/nulrix/releases/tag/m3.2-testnet0) | [Wallet (`wallet-v0.2.2`)](https://github.com/Nulrix-network/nulrix/releases/tag/wallet-v0.2.2) | [Release Signers (`RELEASE_SIGNERS`)](RELEASE_SIGNERS) (`SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`)

**Current Status:** Public **Testnet-0 (M3.2)** live (`tNLRX`, P2P magic `TNC\x02`).
- **Implemented and bit-exact verified (Rust / Python / CUDA):** Nulrix PoW v1.2 (`9/9` golden vectors), canonical `116`-byte header codec, integer ASERT (`aserti3-2d`), Fair-Launch emission math, and standalone `0%` dev-fee CUDA Tensor-Core miner/verifier (`0 B` stack, `0/0` spills across `sm_70/75/86/89`).
- **Node, Pool, Wallet, and Explorer:** `node/zebra` (pinned `ZcashFoundation/zebra v8.0.1` fork with Nulrix PoW v1.2 + 2-epoch LRU cache, integer ASERT, stepped Dev Fund, and **Ironwood-only + V7 (`NU8`)** from block `1`), hardened public Stratum server (`tensorcash_pool`), read-only Wallet API gateway (`tensorcash-wallet-api` with `/v1/build` attestation and `/v1/pools` directory), zero-dependency explorer (`testnet.nulrix.org`), and **Nulrix Wallet v0.2.2** Chrome MV3 extension (`nulrix-wallet-chrome-v0.2.2.zip` on [`wallet-v0.2.2`](https://github.com/Nulrix-network/nulrix/releases/tag/wallet-v0.2.2)).
- **Not yet audited for Mainnet:** Public Testnet-0 soak testing and an independent diff audit are required before Mainnet launch or Mainnet privacy claims.
- **Legacy internal naming note:** Testnet-0 internal crate and CLI binaries keep the legacy `tensorhash_*` naming from early development; full internal rename is scheduled for Mainnet (M4). Wire-level protocol constants (`TNC\x02` P2P magic, `TensorCash-v1.2-HeaderHash` / `TensorCash-v1.2-BlockID` BLAKE3 domain tags) and existing Cargo crate/binary names (`tensorhash`, `tensorcash_pool`, `tensorhash_miner`, `tensorhash_cli`, `tensorcash-wallet-api`) are preserved unchanged to keep Testnet-0 consensus and golden vectors bit-identical.

## Quickstart

### Option A: AI Agent Guided Setup (Fastest)

If you use an AI coding or ops agent (Claude Code, Codex, OpenClaw, Cursor, or Gemini CLI), point it at this repository and the live endpoints so it can verify checksums, configure your node or miner, and run local self-checks:

```text
Inspect this Nulrix Testnet-0 repo (https://github.com/Nulrix-network/nulrix) and docs/POOL_INTEGRATION.md.
Verify release signatures using RELEASE_SIGNERS (Ed25519 fingerprint
SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8):
  ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS
  sha256sum -c SHA256SUMS
Check https://testnet.nulrix.org/v1/build and https://testnet.nulrix.org/v1/network/overview,
then prepare my local Testnet-0 setup (node peers: dnsseed.testnet.nulrix.org:28233,
seed1.testnet.nulrix.org:28233, seed2.testnet.nulrix.org:28233;
official Stratum pool: pool.testnet.nulrix.org:3333) without exposing
loopback RPC or reusing any Mainnet seed.
```

### Option B: Manual Testnet-0 Endpoints, Keyless Mining, and Release Verification

- **Explorer & Leaderboard:** `https://testnet.nulrix.org` (`/#pools`, `/#rewards`)
- **Gateway Build Attestation:** `https://testnet.nulrix.org/v1/build`
- **Public Stratum Pool:** `pool.testnet.nulrix.org:3333` (TCP) / `pool.testnet.nulrix.org:3443` (TLS)
- **P2P Seeds:** `dnsseed.testnet.nulrix.org:28233`, `seed1.testnet.nulrix.org:28233`, `seed2.testnet.nulrix.org:28233`

No seed phrase or private key is needed on a mining rig; pass only your public Testnet-0 `t`-address in `--worker`:

```sh
./tensorhash_miner --stratum pool.testnet.nulrix.org:3333 --worker 'YOUR_TM_ADDRESS.rig1' --device 0 --streams 4
```

Verify downloaded release archives before running them (signing identity `release@nulrix.org` in [`RELEASE_SIGNERS`](RELEASE_SIGNERS), Ed25519 fingerprint `SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`, alongside GitHub Build Provenance Attestations):

```sh
ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS
sha256sum -c SHA256SUMS
```

## Nulrix Wallet Trust Model (`v0.2.2`)

- **Privacy:** Private keys remain in the wallet; Halo 2 proofs are generated locally in the browser and broadcast with the transaction.
- **Created on your device:** keys and 24-word seed stay inside local browser WASM/storage; Halo 2 proofs are generated locally in browser WASM.
- **Signed where you review it:** transfers and Testnet-0 claims are signed locally after you check recipient and fee.
- **Relayed, not held:** the gateway only serves compact chain data and broadcasts signed bytes.

See [`wallet/README.md`](wallet/README.md) for installation, Ironwood shielded transfers, offline Testnet-0 claim signing (`Nulrix-Testnet0-Claim-v1`), and build instructions.

## Canonical Testnet-0 Parameters (`docs/TESTNET0_PARAMS.json`)

Single source of truth enforced by Rust unit tests (`crates/tensorhash/src/network_params.rs` and `crates/tensorhash/src/emission.rs`):
- **Tickers:** `NLRX` (Mainnet), `tNLRX` (Testnet-0); `1 NLRX = 100,000,000` atomic units (`tatoshi`)
- **Target Block Time:** `15` seconds (`5,760` blocks/day, `2,102,400` blocks/year)
- **PoW Algorithm:** **Nulrix PoW v1.2** (`INT8 x INT8 -> INT32`, `D=1024, R=8, B=512`, `EPOCH_BLOCKS=16384` [~2.84 days], Anchor-Dependent unique matrix selection, `2 GiB` Epoch Dataset expanded from `64 MiB` Light-Cache with `K_MIX=128`, `0 B` extra proof)
- **Difficulty Adjustment (DAA):** Integer **ASERT (`aserti3-2d`, `T=15s`, `tau=1800s`, `MAX_FUTURE_DRIFT=60s`)**
- **Fork Choice:** Pure Nakamoto **heaviest cumulative chainwork** (`Zebra v8.0.1` `1000`-block local rollback storage window; operational rollback storage, not consensus finality)
- **Emission (Fair Launch at 15s):** `0%` premine (`height 0 = 0 NLRX`), 14-day linear slow-start (`blocks 1..=80,640`, `10% -> 100%`), `10 NLRX` base subsidy, 3-year halving (`6,307,200` blocks) down to `0.5 NLRX` perpetual tail
- **Fee and Subsidy Separation:**
  - Reference open-source miner dev fee: **`0%`** (`MIT OR Apache-2.0`)
  - Pool operator fee: set independently by each pool operator
  - Protocol Dev Fund: stepped share of block subsidy on-chain: **Year 1 (`1..=2,102,400`): `7.5%`**, **Year 2 (`2,102,401..=4,204,800`): `6.25%`**, **Year 3 (`4,204,801..=6,307,200`): `5.0%`**, hard-coded to **`0%`** from block `6,307,201` (exact total over blocks `1..=6,307,200`: **`391,478,399,957,665` tatoshi = `3,914,783.99957665 NLRX`**)
- **Privacy and Transaction Stack:** **Ironwood + V7 (`NU8`)** from block 1 as the single quantum-recoverable shielded pool (`Orchard`, `Sapling`, and `Sprout` disabled from genesis), `IRONWOOD_BLOCK_ACTION_LIMIT = 128` (`~109 MB/day` worst-case compact sync at 15s), V7 ZIP-317 proportional fees (`1,000 zat/action`, with ZIP-235 60% anti-spam burn / 40% miner share and ZIP-237 reissuance disabled), opt-in Bonsai PQ transparent outputs, ZIP-320 TEX addresses, and viewing keys *(upstream Zcash audits do not cover our fork integration; public Testnet-0 and independent diff review are required before Mainnet privacy claims)*

## Documentation and Security
- [Launch Record & Hardware (Testnet-0 M3.2)](LAUNCH.md)
- [48-Hour Multi-Node WAN Soak Test Report](docs/M3_2_SOAK_48H_REPORT.md)
- [Status & Incidents Log](docs/INCIDENTS.md)
- [Pool Integration Guide (Stratum, CLI vectors, and 3rd-party pool bonus)](docs/POOL_INTEGRATION.md)
- [Nulrix Wallet v0.2.2 Guide and Build Instructions](wallet/README.md)
- [M2 Validation Report and offline fork reconstruction](docs/M2_VALIDATION_REPORT.md)
- [Canonical Testnet-0 Parameters (JSON)](docs/TESTNET0_PARAMS.json)
- [System Architecture](docs/ARCHITECTURE.md)
- [M0.3 Consensus and DAA Audit Report](docs/M0_3_CONSENSUS_REPORT.md)
- [Tokenomics and Execution Roadmap](docs/TOKENOMICS_AND_ROADMAP.md)
- [Stratum v1 Wire Protocol](docs/STRATUM_PROTOCOL.md)
- [Zebra Fork Integration Plan](node/ZEBRA_INTEGRATION_PLAN.md)
- [Security Policy](SECURITY.md) | [License (MIT)](LICENSE-MIT)
