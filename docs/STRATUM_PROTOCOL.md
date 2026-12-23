# TensorCash Stratum v1 Wire Protocol (`tensorhash-stratum/1.0`)

Setting up a Testnet-0 pool or checking shares offline? See the [Pool Integration Guide](POOL_INTEGRATION.md).

Line-delimited JSON-RPC (`\n`-terminated UTF-8) over TCP (terminate TLS via `stunnel` / `haproxy` / `nginx stream` for any non-loopback deployment). Designed for `< 15 ms` block template switching, collision-free multi-rig/multi-GPU nonce partitioning, and direct integration with HiveOS, `tensorcash_pool`, and M2 `Zebra` (`getminingwork`).

---

## 1. Security & Framing Limits (Enforced by `crates/tensorhash/src/stratum.rs` & `pool_main.rs`)

- **Max Line Length:** `4096` bytes (`MAX_STRATUM_LINE_BYTES`); oversized or non-UTF-8 frames immediately disconnect the peer.
- **Strict Typed JSON:** Maximum `16` params per RPC call, `256` bytes per string, zero unescaped control characters.
- **Connection & Concurrency Caps:** Global `--max-connections` cap (`128` default), bounded verification semaphore (`--max-verify-inflight`), read timeout (`--read-timeout-sec 120`), write timeout (`10s`), per-client bounded outbox (`64` messages — stalled clients are dropped without blocking job broadcasts).
- **Public pool limits:** The initial 15 s handshake deadline ends after both
  subscribe and authorize. `--max-submits-per-sec` defaults to 10, with a burst
  of 25; excess submissions return `rate_limited` before PoW verification.
  `--max-conns-per-ip` defaults to disabled (keep it disabled behind a TCP proxy
  and enforce source-IP caps there). `--require-testnet-p2pkh` restricts logins to
  a canonical Testnet-0 P2PKH address with an optional `.rig` suffix.
- **Epoch rollover:** New submissions receive `server_busy` while verification
  drains and the replacement dataset is built. Busy submissions are not kept
  in the share dedup cache.
- **Session Binding & Worker Policy:**
  - `mining.authorize` validates worker names strictly against `[A-Za-z0-9._-]` (`1..=96` chars, no leading/trailing `.`), plus optional constant-time `--auth-token` password verification.
  - `mining.submit` enforces exact match between `params[0]` and the session's authorized worker, and (by default) enforces `(nonce >> 48) == worker_prefix`.
  - Consecutive malformed or invalid-share frames (`>= 16`) disconnect the client.
- **Loopback Guard:** Default `--bind 127.0.0.1:3333` and `--http 127.0.0.1:3334`. Non-loopback binding requires explicit `--allow-non-loopback`.
- **Restart-Safe Accounting:** `--journal <path.jsonl>` persists accepted shares and solved blocks with `sync_data()` durability and idempotent replay on restart.

---

## 2. Session Lifecycle

### 2.1 Subscribe (`Miner -> Pool`)
```json
{"id":1,"method":"mining.subscribe","params":["tensorhash-miner/1.2.0"]}
```

### 2.2 Subscribe Response (`Pool -> Miner`)
```json
{"id":1,"result":[["mining.notify","00000001"],"0001"],"error":null}
```
- `result[0][1]`: subscription ID (hex string).
- `result[1]`: `worker_prefix_hex` — unique 16-bit unsigned prefix (`4` hex chars) assigned to this TCP connection. The miner MUST place this prefix in bits `48..63` of every 64-bit `nonce` (`nonce = (worker_prefix << 48) | local_nonce`), guaranteeing `2^48` unique nonces per rig with zero cross-rig duplicate work.

### 2.3 Authorize (`Miner -> Pool`)
```json
{"id":2,"method":"mining.authorize","params":["tc1YourAddress.rig01","x"]}
```
Response:
```json
{"id":2,"result":true,"error":null}
```

### 2.4 Job Broadcast (`Pool -> Miner`)
```json
{"id":null,"method":"mining.notify","params":["00000001","42","5e17012d...7154ca","ffffffff...000100","ffffffff...000001","true"]}
```
| Index | Field | Type | Meaning |
|---:|---|---|---|
| `0` | `job_id` | string | Unique job identifier (8 hex chars) |
| `1` | `height` | string (u64) | Block height (`epoch = height / 16384` in TensorHash v1.2) |
| `2` | `header_hash_hex` | string (64 hex) | 32-byte canonical `TensorHashHeader::header_hash()` (`BLAKE3("TensorCash-v1.2-HeaderHash" \|\| pre_nonce_108B)`) |
| `3` | `share_target_hex` | string (64 hex) | 32-byte little-endian `U256` pool share target |
| `4` | `block_target_hex` | string (64 hex) | 32-byte little-endian `U256` network block target (ASERT `15s`) |
| `5` | `clean_jobs` | string (`"true"`/`"false"`) | If `"true"`, immediately discard previous jobs |

### 2.5 Share Submission (`Miner -> Pool`)
```json
{"id":3,"method":"mining.submit","params":["tc1YourAddress.rig01","00000001","0001000000003a1f"]}
```
- `params[0]`: session-bound worker name
- `params[1]`: `job_id`
- `params[2]`: 64-bit `nonce` encoded as exactly 16 lowercase hexadecimal characters.

Response (accepted):
```json
{"id":3,"result":true,"error":null}
```
Error codes: `20` malformed / wrong prefix, `21` `stale_job`, `22` `duplicate_share`, `23` `low_difficulty_share`, `24` `unauthorized_worker` / session mismatch, `25` `server_busy` (verification concurrency cap reached).

---

## 3. Nonce Partitioning Across Multi-GPU Rigs (TensorHash v1.2, `BATCH_SHIFT = 9`, `B = 512`)

For a rig assigned `worker_prefix` (`u16`) running `G` GPUs (`gpu_idx ∈ [0, G)`):
```text
local_batch = gpu_idx + step * G        (0 <= local_batch < 2^39)
batch_id    = (uint64_t(worker_prefix) << 39) | local_batch
base_nonce  = batch_id << 9             == (uint64_t(worker_prefix) << 48) | (local_batch << 9)
```
Because `batch_id = nonce >> 9` stays constant across all `512` nonces of a GPU batch, `slot 0` (`base_nonce`) acts as `x_anchor` for the Anchor-Dependent selection of all 8 unique epoch weight matrices (`8 × 1 MiB`) across the `[512 × 1024] × [1024 × 1024]` Fused Tensor-Core GEMM pass.
