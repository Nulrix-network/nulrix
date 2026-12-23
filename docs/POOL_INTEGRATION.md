# Add Nulrix (Testnet-0) to Your Pool

**Website & Explorer:** [nulrix.org](https://nulrix.org) | [testnet.nulrix.org](https://testnet.nulrix.org) | [Pools Directory](https://testnet.nulrix.org/#pools)
**Repository & Releases:** [https://github.com/Nulrix-network/nulrix](https://github.com/Nulrix-network/nulrix) (`m3.2-testnet0`, signing key in [`RELEASE_SIGNERS`](../RELEASE_SIGNERS), `SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`)

Nulrix (`NLRX` Mainnet / `tNLRX` Testnet-0) uses a **new PoW algorithm (`Nulrix PoW v1.2`, `INT8 x INT8 -> INT32`, `2 GiB` epoch dataset)**, not a KawPow or ProgPoW patch. *Legacy naming note:* Testnet-0 internal crate and CLI binaries keep the legacy `tensorhash_*` naming from early development; full internal rename is scheduled for Mainnet (M4). Pick whichever integration path fits your stack:

- **Option A (AI agent assisted, fastest):** Point your coding or ops agent at this file, `docs/STRATUM_PROTOCOL.md`, and `test-vectors/tensorhash_v1_vectors.json` to wire `zebrad` + `tensorcash_pool` (or validate your custom verifier against `tensorhash_cli --eval` and `--verify-header`).
- **Path A (reference Stratum server, ~15 min):** Run the open-source reference Stratum server `tensorcash_pool` next to `zebrad` with zero custom PoW code. Build your UI and payouts against its append-only `ledger.jsonl`.
- **Path B (custom pool stack):** Connect your own pool daemon to `zebrad` JSON-RPC (`getblocktemplate` / `submitblock`), link or call the Rust `tensorhash` crate for share validation, and pass all golden vectors below bit-for-bit.

---

## 1. Run a `zebrad` node (never expose RPC publicly)

Download the pinned M3.2 release tarball from [https://github.com/Nulrix-network/nulrix/releases/tag/m3.2-testnet0](https://github.com/Nulrix-network/nulrix/releases/tag/m3.2-testnet0) (`m3.2-testnet0`), verify `SHA256SUMS.sig` against [`RELEASE_SIGNERS`](../RELEASE_SIGNERS) (`SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`) and GitHub Build Provenance Attestations, verify checksums, and start `zebrad` with a loopback-only RPC listener:

```sh
ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS
sha256sum -c SHA256SUMS
```

**Pool VPS sizing:** `4 vCPU / 8 GB RAM / 60 GB NVMe / 4 GB swap` is the
minimum planning target; **16 GB RAM is recommended** for sync and OS headroom.
The pool releases its old 2 GiB dataset and drains in-flight verifiers before
allocating its replacement, eliminating overlapping pool datasets at rollover.
Shares receive `server_busy` during the rebuild; the pool does not fall back to
stateless verification. This is sizing guidance, not a measured full-stack
peak on an 8 GB VPS. The node, OS, and filesystem cache still need their own
headroom; monitor RSS and swap during initial sync and the first rollover.

```toml
# /etc/tensorcash/zebrad-pool.toml
[network]
network = "Testnet"
listen_addr = "0.0.0.0:28233"
cache_dir = false
initial_testnet_peers = [
  "dnsseed.testnet.nulrix.org:28233",
  "seed1.testnet.nulrix.org:28233",
  "seed2.testnet.nulrix.org:28233",
]

[state]
cache_dir = "/var/lib/tensorcash/state"
ephemeral = false

[rpc]
listen_addr = "127.0.0.1:28232"
enable_cookie_auth = false
debug_force_finished_sync = false

[mining]
miner_address = "<YOUR_POOL_tm_ADDRESS>"
extra_coinbase_data = "YourPoolName"
```

Verify the node is synced to the public chain before accepting shares:
- `getblockhash [0]` must return `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20`.
- `getinfo` must show `connections >= 1` and current chain tip matching the explorer (`https://testnet.nulrix.org`).
- **Keep `debug_force_finished_sync = false`** on live pools so you never mine on an isolated chain.
- **Do not alter coinbase outputs returned by `getblocktemplate`**: the Year 1-3 on-chain Protocol Dev Fund output is consensus-enforced.

---

## 2. Path A: Run `tensorcash_pool` (Stratum v1 drop-in)

```bash
./bin/tensorcash_pool \
  --node-rpc 127.0.0.1:28232 \
  --bind 127.0.0.1:13333 \
  --http 127.0.0.1:13334 \
  --profile MAINNET \
  --share-diff 8388608 \
  --max-connections 256 \
  --max-verify-inflight 3 \
  --require-testnet-p2pkh \
  --journal /var/lib/tensorcash-pool/ledger.jsonl
```

Put HAProxy / `nginx stream` / `stunnel` in front of `127.0.0.1:13333` with per-IP connection limits (`conn_cur` / `conn_rate`). Reference: [Stratum wire protocol](STRATUM_PROTOCOL.md) (`tensorhash-stratum/1.0`, line-delimited JSON-RPC, 16-bit `worker_prefix` placed in nonce bits `48..63`).

`--require-testnet-p2pkh` rejects malformed or non-`tm...` logins at `mining.authorize` so miners do not waste work on uncredited shares.

Official Nulrix Testnet-0 reference Stratum endpoint: `pool.testnet.nulrix.org:3333` (TCP) / `pool.testnet.nulrix.org:3443` (TLS).

### 2.1 Stratum v1 wire contract (`miner/cuda/stratum_client.cuh`)

The exact same signed `tensorhash_miner` binary works on both the official pool and any independent third-party pool without modification; miners only change `--stratum <host:port>` and pass their public Testnet-0 `t`-address in `--worker` (no seed phrase or private key on the rig):

```sh
./tensorhash_miner --stratum <your-pool-host:port> --worker <YOUR_TESTNET_T_ADDR>.rig1 --device 0 --streams 4
```

Line-delimited JSON-RPC (`\n`-terminated UTF-8, max `4096` bytes/line) matching `miner/cuda/stratum_client.cuh`:

- **`mining.subscribe` (`Miner -> Pool` / `Pool -> Miner`):**
  ```json
  {"id":1,"method":"mining.subscribe","params":["tensorhash-miner/1.2.0"]}
  {"id":1,"result":[["mining.notify","00000001"],"0001"],"error":null}
  ```
  `result[1]` is the 4-hex 16-bit `worker_prefix` placed in nonce bits `48..63`.
- **`mining.authorize` (`Miner -> Pool` / `Pool -> Miner`):**
  ```json
  {"id":2,"method":"mining.authorize","params":["tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F.rig1","x"]}
  {"id":2,"result":true,"error":null}
  ```
- **`mining.notify` (`Pool -> Miner`, 6 quoted string params: `job_id`, `height`, `header_hash_hex`, `share_target_le_hex`, `block_target_le_hex`, `clean_jobs`):**
  ```json
  {"id":null,"method":"mining.notify","params":["00000001","16815","5e17012d37f03615d9a46f38136edcce42707c3d577d017d0545a77a0f7154ca","ffffffffffffffffffffffffffffffffffffffffffffffffffffffff00010000","ffffffffffffffffffffffffffffffffffffffffffffffffffffffff00000100","true"]}
  ```
- **`mining.submit` (`Miner -> Pool`, `id >= 100`, 3 quoted string params: `worker`, `job_id`, 16-char lowercase hex `nonce` / `Pool -> Miner`):**
  ```json
  {"id":100,"method":"mining.submit","params":["tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F.rig1","00000001","00010000005310ed"]}
  {"id":100,"result":true,"error":null}
  ```

---

## 3. Path B: Custom pool stack (block format and verifier)

### 3.1 `getblocktemplate` -> `116`-byte canonical header

All 32-byte hashes returned by `getblocktemplate` are in **display hex order** (big-endian). Reverse each 32-byte value to internal serialized byte order when filling the canonical `116`-byte header:

| Byte offset | Size | Field | Encoding / RPC source |
|---:|---:|---|---|
| `0..4` | `4 B` | `version` | `u32` LE (`1`) |
| `4..36` | `32 B` | `prev_block_id` | reversed `previousblockhash` |
| `36..68` | `32 B` | `merkle_root` | reversed `defaultroots.merkleroot` |
| `68..100` | `32 B` | `block_commitments` | reversed `defaultroots.blockcommitmentshash` (fallback: `blockcommitmentshash`) |
| `100..104` | `4 B` | `time` | `u32` LE (`curtime`) |
| `104..108` | `4 B` | `bits` | `u32` LE (parsed from 8-char hex `bits`, canonical encoding enforced) |
| `108..116` | `8 B` | `nonce` | `u64` LE |

**Domain-separated hashes (consensus-frozen; do NOT modify the literal prefix bytes):**
- `header_hash = BLAKE3("TensorCash-v1.2-HeaderHash" || header[0..108])` *(PoW input sent to miners)*
- `block_id = BLAKE3("TensorCash-v1.2-BlockID" || header[0..116])` *(chain link hash)*
- `pow_hash = TensorHash_v1_2(profile, height, header_hash, nonce)` *(must be `<= target_le(bits)`)*

**Full serialized block for `submitblock`:**
```text
header[0..116] || CompactSize(1 + len(transactions)) || coinbasetxn.data || transactions[0].data || ...
```

### 3.2 Share verification

Use the `tensorhash` Rust crate (`crates/tensorhash/`) with `Params::MAINNET` (even on Testnet-0!). Reuse a cached `EpochDataset` (`2 GiB`) per epoch (`epoch = height / 16384`) in the hot path. At rollover, stop admitting share verifications and release every reference to the old dataset before building its replacement. Return `server_busy` until the new dataset is ready; use light evaluation only for individual diagnostics.

- Batch size: `B = 512` (`batch_shift = 9`), so `batch_id = nonce >> 9`.
- Miners partition nonces via the pool-assigned 16-bit prefix: `nonce = (worker_prefix << 48) | local_nonce`.
- Target check: `meets_target(&pow_hash, &target_le)`.

---

## 4. Golden test vectors and one-shot CLI checks

Full JSON files (9 TensorHash vectors + ASERT/header/invalid-bits vectors):
- [`test-vectors/tensorhash_v1_vectors.json`](../test-vectors/tensorhash_v1_vectors.json)
- [`test-vectors/asert_header_v1_2_vectors.json`](../test-vectors/asert_header_v1_2_vectors.json)

| Vector ID | Height (Epoch) | `header_hash_hex` | `nonce` (`batch_id`) | Expected `pow_hash_hex` |
|---|---:|---|---:|---|
| `mainnet_genesis_0` | `0` (`0`) | `0000000000000000000000000000000000000000000000000000000000000000` | `0` (`0`) | `20654626315bd7716bce0d1e6941f31cf20f0ec9aa6a875e346829be50f7b70e` |
| `mainnet_batch_boundary_511` | `42` (`0`) | `5e17012d37f03615d9a46f38136edcce42707c3d577d017d0545a77a0f7154ca` | `511` (`0`) | `f6047b2c82600ebff335cd2e63c3335c25fabad5fe43af8b1532012ce94160ec` |
| `mainnet_batch_boundary_512` | `42` (`0`) | `5e17012d37f03615d9a46f38136edcce42707c3d577d017d0545a77a0f7154ca` | `512` (`1`) | `d425713fc26e2532533660ed7d70e759a8b49d3fb9527348daffa1c06616a304` |
| `mainnet_epoch1_h16384` | `16384` (`1`) | `10304c8c02949ba85028a6809dcf27b100ed9e68ee398428d063baa8fe519693` | `987654321` (`1929012`) | `b7015cad693c288c23d5605218069082e51a2006d46353567e895889367d8271` |

**Epoch seeds (verify your epoch derivation and rollover early):**
- Epoch `0` (blocks `0..=16383`): `ab1fa9827de3da1ea50e7d5d3f0c1eccbe3eb2f4855fb58e57b861669b6704ae`
- Epoch `1` (blocks `16384..=32767`): `dbd18e20befd558b8e9cbc62af2f64b67cc8cbf34aa1ce8cced43dd9e0655a72`

### Evaluate a submitted nonce (`--eval`)

Use `MAINNET` for Testnet-0; `TINY` is for test fixtures only. The command uses
a 64 MiB MAINNET Light Cache plus working memory instead of the 2 GiB epoch
dataset. It evaluates one nonce (decimal or `0x`-prefixed hex) and prints the
trace and raw PoW hash as JSON. It does not check the pool's share target.

```sh
tensorhash_cli --eval MAINNET 16384 10304c8c02949ba85028a6809dcf27b100ed9e68ee398428d063baa8fe519693 987654321
```

```json
{
  "profile": "MAINNET",
  "height": 16384,
  "epoch": 1,
  "epoch_seed_hex": "dbd18e20befd558b8e9cbc62af2f64b67cc8cbf34aa1ce8cced43dd9e0655a72",
  "header_hash_hex": "10304c8c02949ba85028a6809dcf27b100ed9e68ee398428d063baa8fe519693",
  "nonce": 987654321,
  "nonce_hex": "0x000000003ade68b1",
  "batch_id": 1929012,
  "selected_indices": [1763, 350, 553, 1498, 1520, 1100, 212, 1403],
  "pow_hash_hex": "b7015cad693c288c23d5605218069082e51a2006d46353567e895889367d8271"
}
```

### Check a canonical header (`--verify-header`)

The following example uses the synthetic `hdr_genesis_v1_2` fixture at height 0,
**not** the live Testnet-0 genesis header. Pass the actual height separately;
it is not encoded in the 116-byte header. This checks version 1, canonical
`bits`, and the PoW against the header's own target. It does not validate that
the target, timestamp, or other fields are correct for a live chain tip.

```sh
tensorhash_cli --verify-header MAINNET 0 \
  0100000000000000000000000000000000000000000000000000000000000000000000005fa519d7776aa8453f302af97ac90bdd1188d600cf778f3aba6c38442e86025d2fb94d839785b241f1b93d051d01fe5b2f725fbd4a61798c716613271720e624f07c276bffff00210000000000000000
```

```json
{
  "profile": "MAINNET",
  "height": 0,
  "epoch": 0,
  "version": 1,
  "time": 1797750000,
  "bits_hex": "0x2100ffff",
  "nonce": 0,
  "header_hash_hex": "44abc8e802098c4c01350798fe995818f70e96fe2c3731a2c507d34ef89a3fbb",
  "block_id_hex": "f3c370beec68c850aaaee210866255b8ba12f528ac5d0a21c49113f05b2ae18b",
  "block_id_display_hex": "8be12a5bf01391c4210a5dac28f512bab855628610e2aeaa50c868ecbe70c3f3",
  "target_le_hex": "000000000000000000000000000000000000000000000000000000000000ffff",
  "pow_hash_hex": "38776f274bc2d8b2625863046d152a68fe7eb30a23c2b5f96fa1975deafc909c",
  "meets_target": true
}
```

`block_id_hex` is in serialized byte order; `block_id_display_hex` reverses its
bytes for display/RPC. Compare the raw `pow_hash_hex` to `target_le_hex` as
little-endian 256-bit integers. `--verify-header` exits `0` if the hash meets the
target or `1` if it does not; both return JSON on stdout. Both commands exit `2`
with a diagnostic on stderr and no JSON if the input is invalid.

---

## 5. Network parameters reference (`Testnet-0`)

| Parameter | Value |
|---|---|
| Name / ticker | Nulrix Testnet-0 / `tNLRX` (Mainnet: `NLRX`) |
| Website / Explorer | `https://nulrix.org` / `https://testnet.nulrix.org` |
| PoW algorithm | `Nulrix PoW v1.2` (`INT8 x INT8 -> INT32`, `D=1024, R=8, B=512, K_MIX=128`; internal crate `tensorhash`) |
| Dataset / Light cache | `2048 MiB` Epoch Dataset / `64 MiB` Light Cache (`0 B` extra header proof) |
| Epoch length | `16,384` blocks (`~2.84 days` at `15 s`) |
| Target block time / DAA | `15 s` / integer `ASERT` (`aserti3-2d`, `tau = 1800 s`, max future drift `60 s`) |
| Network magic | `TNC\x02` (`0x544e4302`, consensus-frozen) |
| P2P seeds | `dnsseed.testnet.nulrix.org:28233`, `seed1.testnet.nulrix.org:28233`, `seed2.testnet.nulrix.org:28233` |
| Ports (P2P / RPC) | `28233` / `28232` (loopback RPC only) |
| Genesis hash (Testnet-0) | `bb56038c3612d182323591c2900ad8e4f3f53a0c8c236a07aea5feb6e78c6a20` (`time = 1797796800`, `bits = 1e00ffff`) |
| Address formats | Transparent P2PKH `tm...` (version `[0x1D, 0x25]`), TEX `textest1...`, Shielded-only Ironwood UA `utest1...` |
| Smallest unit | `1 NLRX = 100,000,000` atomic units (`tatoshi`, `8` decimals) |
| Coinbase maturity | `100` blocks |
| Emission & Dev Fund | `0%` premine; 14-day slow-start (`1.0 -> 10.0 NLRX`, `80,640` blocks); 3-year halving (`6,307,200` blocks); `0.5 NLRX` tail; Dev Fund `7.50%` Y1 -> `6.25%` Y2 -> `5.00%` Y3 -> `0%` from block `6,307,201` (exact total `3,914,783.99957665 NLRX` = `391,478,399,957,665` tatoshi) |
| Testnet-0 Dev Fund address | `tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL` |
| Transactions & privacy | `V7` (`NU8`), Ironwood-only shielded pool (`128` actions/block cap; Sprout/Sapling/Orchard disabled), `ZIP-317` fees (`1,000 zat`/action), `ZIP-235` `60%` fee burn |
| Reference miner | Zero-cuBLAS CUDA (`sm_70-sm_89`, `0%` dev fee, `MIT OR Apache-2.0`) |

---

## 6. Third-party pool incentive (`Testnet-0`)

Track B reserves **1,000 NLRX each** for up to **3 independent third-party
Stratum pools** (`3,000 NLRX` out of the `7,750 NLRX` Track B budget, funded
from the post-genesis Year 1 Protocol Dev Fund). Eligibility requires
verifiably independent operation (separate operator, public Stratum endpoint
and status/payout page or API; separate ASN is treated as a diagnostic signal
rather than a hard requirement), `72h+` continuous uptime, and verifiable real
accepted shares subject to manual anti-Sybil review. Registered pools appear
live in the on-chain Pools directory at `https://testnet.nulrix.org/#pools`
(`GET /v1/pools`). For full closing and payout rules, see `LAUNCH.md` and
`https://testnet.nulrix.org/#rewards`.
