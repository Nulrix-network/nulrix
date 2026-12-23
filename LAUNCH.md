# Nulrix Launch Record & Verified Hardware (Testnet-0 M3.2)

Nulrix (`NLRX` / `tNLRX`) is an open Tensor Core GPU Proof-of-Work Layer-1 (`Nulrix PoW v1.2`) targeting accessible NVIDIA Tensor Core hardware (including Volta V100, CMP, Turing, Ampere, and Ada GPUs) that any operator can verify independently from source and signed release artifacts. Private keys remain in the wallet; Halo 2 proofs are generated locally in the browser and broadcast with the transaction. External L2 verifiable-compute broker work is tracked separately on the `M3.3+` roadmap and is not part of the current L1 consensus layer.

*Legacy naming note:* Testnet-0 internal crate and CLI binaries keep the legacy `tensorhash_*` naming from early development; full internal rename is scheduled for Mainnet (M4).

## 1. Verifiable Launch Record (Testnet-0 M3.2)

| Field | Value |
|---|---|
| **Network** | `Nulrix Testnet-0` (`tNLRX`, P2P magic `TNC\x02`, ports `28233` P2P / `28232` loopback RPC) |
| **Release Tag** | `m3.2-testnet0` |
| **Commit SHA** | Signed tag `m3.2-testnet0` (verify via `git tag -v m3.2-testnet0` against [`RELEASE_SIGNERS`](RELEASE_SIGNERS)) |
| **Public Launch Timestamp (UTC)** | `2026-12-23T18:15:05Z` |
| **Genesis Block Hash** | `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20` (`2026-12-20T20:00:00Z`, `bits=1e00ffff`) |
| **First Public Block / Height** | `16,815` (`994a872832632f2d2d992855dc4970b42c7c664d0d1c2ec2ea0ae1cc610d1caf`, mined live on `pool.testnet.nulrix.org:3333`) |
| **Release Signing Identity** | `release@nulrix.org` (files/git) & `372621786+JCDenton77@users.noreply.github.com` (git) in [`RELEASE_SIGNERS`](RELEASE_SIGNERS) |
| **Release Signing Fingerprint** | `SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8` (Ed25519) |
| **Verification Command** | `ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS && sha256sum -c SHA256SUMS` |

### 48h Soak Window vs Epoch 0 -> Epoch 1 Rollover

- **48h Multi-Node WAN Soak Window (`2026-12-21T17:28:35Z` to `2026-12-23T17:46:01Z`):** At nominal `15s` block spacing, 48 hours corresponds to `~11,520` blocks. Because block `1` started `21.5h` after the fixed genesis timestamp (`2026-12-20T20:00:00Z`), integer ASERT caught up the initial schedule deficit during `blocks 1..~6,500` and then held **`15.042 s/block`** across the steady-state `9,808`-block segment (`7,000..16,808`), reaching **`16,805`** total blocks with `0` orphans and `0` forks ([`docs/M3_2_SOAK_48H_REPORT.md`](docs/M3_2_SOAK_48H_REPORT.md)).
- **Live Epoch 0 -> Epoch 1 Rollover (Block `16,384`):** Crossed cleanly at `2026-12-23T16:01:53Z` (`hash e19708cdcf0fe4cf3594027b26836a65e8815ecb6f37ac7bb743a2cf7dcd6811`, `dt = 29 s` from `16,383`). Single-flight Epoch 1 DAG generation (`dag_gens: {"0": 1, "1": 1}` on all 3 nodes) kept peak `zebrad` `VmHWM` at `4.162 - 4.351 GiB` (`0 B` swap on both VPS seeds).

### Live UI E2E Shielded Verification (`t -> z -> z`, `Nulrix Wallet v0.2.2`) & Unedited Demo

- **Wallet Patch Release (`wallet-v0.2.2`):** [`nulrix-wallet-chrome-v0.2.2.zip`](https://github.com/Nulrix-network/nulrix/releases/tag/wallet-v0.2.2) (`SHA-256: 741edf3b42def0d3a030f6f3941d2fe32626bf88d4b1e9e9b79d1be7563fa50a`, signed with `RELEASE_SIGNERS`; Linux node/pool/miner binaries remain on [`m3.2-testnet0`](https://github.com/Nulrix-network/nulrix/releases/tag/m3.2-testnet0)).
- **Cold Ironwood Scan (Clean Profile, `1200 rpm` Gateway):** `17,264` blocks scanned in `362.8 s` against live `https://testnet.nulrix.org` with `0` HTTP `429` responses.
- **Live UI `t -> z` (Shield `1.00 tNLRX`, `Review -> Prove & broadcast`):** txid `ff7a69bf2080015006aa12f35309ae3a9866ec796e97c92fe8647c5bb0af6d5f`, confirmed in block **`17,265`** (`44ebbc59216ff2785d907e5a5aaf2fbfd4ccdb7d3b0b4614e157204ec0e09523`), local browser Halo 2 WASM proof **`32.17 s`**, fee `3,000 zat`, shielded UI balance updated to `1.00 tNLRX`.
- **Live UI `z -> z` (Private `0.25 tNLRX`, `Review -> Prove & broadcast`):** txid `01576fef86049bcbfca7d545b62f64459074dc6f3020f98ba8999f3c3b648cb9`, confirmed in block **`17,274`** (`922e3268d307bec547d6848accd583d8beb9c1e8b1e0ae783cf4b140b8c435d7`), local browser Halo 2 WASM proof **`32.23 s`**, fee `2,000 zat`, shielded change UI balance updated to `0.74998 tNLRX`.
- **Unedited Single-Take Live Demo Video:** [https://nulrix.org/media/nulrix-testnet0-demo.mp4](https://nulrix.org/media/nulrix-testnet0-demo.mp4) (`1280x720`, `24 fps`, `143.6 s`, `7.4 MB`, H.264 High `yuv420p`, recorded `2026-12-23 UTC`; live on-camera `t -> z` shield `3ff9e55d0971ef78b4952628a9e8485724da24bd9d2e6c8d5e7dc7f5b5dea934`, `32.56 s` Halo 2 proof, confirmed at block `17,301`).

## 2. Emission, Exact Dev Fund Math, and Testnet-0 Incentives

All consensus subsidy rules live in [`crates/tensorhash/src/emission.rs`](crates/tensorhash/src/emission.rs) and mirror [`docs/TESTNET0_PARAMS.json`](docs/TESTNET0_PARAMS.json):

- **Premine / ICO / VC:** `0%` (genesis block `height == 0` mints `0`).
- **Fee Separation:** `0%` reference miner dev fee (`MIT OR Apache-2.0`); pool fees are set independently by each pool operator.
- **Block Spacing:** `15s` target (`5,760` blocks/day, `2,102,400` blocks/year).
- **14-Day Linear Slow-Start:** blocks `1..=80,640`, linear ramp from `1.0 NLRX` (`10%`) to `10.0 NLRX` (`100%`).
- **Halving & Tail Floor:** every `3` years (`6,307,200` blocks): `10 -> 5 -> 2.5 -> 1.25 -> 0.625 NLRX`, followed by a `0.5 NLRX/block` perpetual tail floor.
- **Protocol Dev Fund (Stepped Sunset):** transparent 2-of-3 multisig share of block subsidy: Year 1 (`1..=2,102,400`) `7.50%`, Year 2 (`2,102,401..=4,204,800`) `6.25%`, Year 3 (`4,204,801..=6,307,200`) `5.00%`, permanently `0.00%` starting at block `6,307,201`.
- **Exact Consensus Total (blocks `1..=6,307,200`):** **`391,478,399,957,665` tatoshi (`3,914,783.99957665 NLRX`)**, with exact `0` at block `6,307,201`. Enforced by Rust unit test `exact_dev_fund_total_to_the_last_tatoshi_and_zero_after_sunset` in [`crates/tensorhash/src/emission.rs`](crates/tensorhash/src/emission.rs).
- **Testnet-0 Incentives (`up to 25,000 NLRX`):**
  - **Source:** funded exclusively from the post-genesis **Year 1 Protocol Dev Fund** (2-of-3 multisig): NO premine, NO genesis allocation, NO extra emission; team hardware is excluded.
  - **Tracks:** Track A (Miners) `13,250 NLRX` (cap `1,325 NLRX`/address); Track B (Nodes & Independent Pools) `7,750 NLRX`; Track C (Wallet, Shielded UX & Bug Bounty) `4,000 NLRX`.
  - **Track B Pool Grants (`3 x 1,000 NLRX`):** require verifiably independent operation (separate operator, public Stratum endpoint plus status/payout page or API; separate ASN is used as a diagnostic signal rather than a hard requirement), `72h+` continuous uptime, and verifiable real accepted shares subject to manual anti-Sybil review.
  - **Closing & Payout Rules:** closes at an announced cutoff height/UTC with a frozen SHA-256 registry and a 7-day appeal window. Paid from the post-genesis Year 1 Protocol Dev Fund (2-of-3 multisig) in 4 equal monthly tranches of 25%, starting within 30 days after Mainnet genesis once Dev Fund outputs mature (no premine, no extra emission; no payouts if Mainnet does not launch; pre-reset snapshots carried over on emergency reset).

## 3. Tested GPU Hardware Tables

Every value below is taken directly from recorded repository artifacts, git tag `bench-v1.2-hive-20261220`, and live M3.2 runs. Unmeasured columns are explicitly marked `n/a (pending M3.2 run)`.

### A. Local Kernel Ceiling (`--bench-ceiling`)

| GPU Model | Arch | VRAM | Driver / CUDA | Exact Vectors | Fused 8-Stream + Graph Speed | Efficiency | Indicative NVML Board Power* | Repo Source |
|---|---|---|---|---:|---:|---:|---:|---|
| **NVIDIA CMP 50HX** | `sm_75` (56 SMs) | `9,788 MiB` | `580.173.02` / `CUDA 12.9.86` | `9/9` (`11/11` act) | `1.579 M nonces/s` (`13.24` eff TMAC/s) | `15,370` nonces/J | `102.7 W` (`53,300 mJ / 518.863 ms`) | Tag `bench-v1.2-hive-20261220` (`results.json`, `cmp-50hx.txt`) |
| **NVIDIA GeForce RTX 3080** | `sm_86` (68 SMs) | `9,875 MiB` | `580.173.02` / `CUDA 12.9.86` | `9/9` (`11/11` act) | `4.576 M nonces/s` (`38.39` eff TMAC/s) | `27,099` nonces/J | `168.9 W` (`30,230 mJ / 179.004 ms`) | Tag `bench-v1.2-hive-20261220` (`results.json`, `rtx-3080.txt`) |
| **NVIDIA GeForce RTX 4060 Ti** | `sm_89` (34 SMs) | `7,806 MiB` | `580.173.02` / `CUDA 12.9.86` | `9/9` (`11/11` act) | `5.183 M nonces/s` (`43.47` eff TMAC/s) | `41,552` nonces/J | `124.7 W` (`19,715 mJ / 158.069 ms`) | Tag `bench-v1.2-hive-20261220` (`results.json`, `rtx-4060-ti.txt`) |
| **NVIDIA GeForce RTX 4070** | `sm_89` (46 SMs) | `11,900 MiB` | `610.43.03` / `CUDA 12.9.86` | `9/9` (`11/11` act) | `7.256 M nonces/s` (`60.87` eff TMAC/s) | `40,383` nonces/J | `179.7 W` (`20,286 mJ / 112.893 ms`) | Tag `bench-v1.2-hive-20261220` (`results.json`, `rtx-4070.txt`) |

\* *NVML ceiling power note:* derived deterministically from NVML total-board-energy delta over the timed batch loop (`board_energy_mj / elapsed_ms`) on each board's existing clock/power settings, excluding warmup, Light-Cache, and DAG setup, with no idle subtraction. Sub-second NVML deltas are indicative board telemetry, not wall-meter power.

### B. Live Stratum Network Runs (`--stratum`)

| GPU Model | Arch / VRAM | Driver / CUDA | Run Profile & Endpoint | Sustained Speed | NVML Board Power | Time to 1st Share | Accepted / Rejected & Blocks | Repo Source |
|---|---|---|---|---:|---:|---:|---|---|
| **NVIDIA Tesla V100-SXM2-32GB** | `sm_70` / `32 GiB` | `580.196.07` / `CUDA 13.0` | **M3.2 Public Pool Smoke** (`pool.testnet.nulrix.org:3333`, `60.15 s`, 4 streams, `share_diff=8,388,608`) | `1.739 M nonces/s` | `268.4 W` snapshot (`300 W` PL) | **`13.29 s`** (`0.68 s` Epoch 1 DAG) | `15` acc / `0` rej; live block **`16,815`** (`994a872832632f2d2d992855dc4970b42c7c664d0d1c2ec2ea0ae1cc610d1caf`) | Live M3.2 cutover verification |
| **NVIDIA Tesla V100-SXM2-32GB** | `sm_70` / `32 GiB` | `580.196.07` / `CUDA 13.0` | **48h WAN Soak** (`48h 17m`, 4 streams, `share_diff=2,097,152`) | `1.758 M nonces/s` live (`14.74 TMAC/s`; `1.691 M` pool avg) | `273.5 W` 48h mean (max `278.9 W`) | `n/a (soak harness)` | `144,989` acc; `16,805` blocks / `0` orphans | [`docs/M3_2_SOAK_48H_REPORT.md`](docs/M3_2_SOAK_48H_REPORT.md) |
| **NVIDIA GeForce RTX 4070** | `sm_89` / `11,900 MiB` | `610.43.03` / `CUDA 12.9.86` | **M3.1 RC3 LAN Stratum** (`120.15 s`, zero-cuBLAS ELF) | `5.849 M nonces/s` | `n/a (pending M3.2 run)` | `n/a (pending M3.2 run)` | `21,197` acc / `0` rej; `9/9` mainchain blocks | [`docs/M3_1_TESTNET0_REPORT.md`](docs/M3_1_TESTNET0_REPORT.md) |

### Unverified Hardware (Community Reports Welcome)

- **NVIDIA RTX 50-series (Blackwell):** PTX forward-compatibility (`compute_89`) is compiled into `miner/cuda/Makefile`, but no physical Blackwell GPU has been tested yet.
- **Other NVIDIA consumer / workstation boards** not listed above (for example RTX 20-series, RTX 3060/3070/3090, RTX 4080/4090, A100, L4, H100) have not been benchmarked yet.
- **AMD ROCm / WMMA GPUs:** no AMD kernel backend exists yet (planned for `M3.3`).

## 4. Three Ways to Verify Independently (No Chat Required)

1. **Verify bit-exact CPU vs CUDA PoW on all 9 golden vectors:**
   ```sh
   cargo test --release --offline --locked --manifest-path crates/tensorhash/Cargo.toml
   ./tensorhash_miner --exact-vectors test-vectors/tensorhash_v1_vectors.json 0
   ```
   Expected result: `9/9 vectors 100% BIT-EXACT` (`EXACT_RC=0`).

2. **Connect a GPU to the public Stratum pool (`stratum+tcp://pool.testnet.nulrix.org:3333`, TLS `:3443`) using keyless mining:**
   No seed phrase or private key is needed on the mining rig; pass only a public Testnet-0 `t`-address in `--worker`:
   ```sh
   ./tensorhash_miner --stratum pool.testnet.nulrix.org:3333 --worker 'YOUR_TM_ADDRESS.rig1' --device 0 --streams 4
   ```
   Verify your first accepted share in miner output, then check live block height, seed status, pool directory, and Track A work on `https://testnet.nulrix.org`.

3. **Run your own full node or independent Stratum pool from scratch:**
   Follow [`docs/POOL_INTEGRATION.md`](docs/POOL_INTEGRATION.md) to reproduce the reference PoW vector offline with `tensorhash_cli --eval`, sync a `zebrad` Testnet-0 node from public seeds (`dnsseed.testnet.nulrix.org:28233`, `seed1.testnet.nulrix.org:28233`, `seed2.testnet.nulrix.org:28233`), and validate block/share verification independently.

## 5. Responsible Testing & Security Reporting

- Run active stress tests, fuzzing, and adversarial load tests **only against your own local nodes and private pool instances**. Do not flood or load-test the public pool (`pool.testnet.nulrix.org`) or public seed nodes.
- Report security vulnerabilities privately to **`security@nulrix.org`** or via GitHub Security Advisories as described in [`SECURITY.md`](SECURITY.md).

## 6. Future Mainnet Launch Commitment

Mainnet (`M4`) will follow the same verifiable launch record format in `LAUNCH.md`, plus:
- A publicly announced UTC genesis timestamp published in advance of launch.
- A genesis block commitment anchored to a live Bitcoin block hash chosen after the announcement window.
- Independent external review of the Zebra consensus diff and PoW implementation before Mainnet launch or Mainnet privacy claims.
