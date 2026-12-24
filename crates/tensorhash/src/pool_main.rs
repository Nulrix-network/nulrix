//! TensorCash Reference Stratum v1 Pool (`tensorhash-stratum/1.0`, Milestone M1 Hardened).
//!
//! Security & Consensus Architecture:
//! - Uses **TensorHash v1.2** (`EpochDataset` cached verification) + integer **ASERT**
//!   (`aserti3-2d`, `T=15s`, `tau=1800s`) + canonical `116`-byte `TensorHashHeader`.
//! - Hardened against Stratum P0 DoS vectors:
//!   * Strict bounded line reader (`MAX_STRATUM_LINE_BYTES = 4096 B`) and typed JSON parser.
//!   * Global concurrent connection cap (`--max-connections`, default `128`).
//!   * Socket read & write deadlines (`--read-timeout-sec`, `10s` write timeout).
//!   * Decoupled per-connection bounded writer channels (`sync_channel(64)`): `broadcast_job`
//!     NEVER holds a global mutex across blocking socket writes and evicts stalled clients.
//!   * Strict `mining.authorize` worker validation (`[A-Za-z0-9._-]`, optional `--auth-token`),
//!     session-bound worker enforcement on `mining.submit`, and assigned 16-bit nonce prefix check.
//!   * Bounded verification concurrency semaphore (`--max-verify-inflight`) + consecutive bad-share ban.
//!   * Bounded FIFO deduplication cache (`DEFAULT_MAX_DEDUP_ENTRIES = 200_000`) + stale-job pruning.
//!   * Restart-safe append-only fsync share/block ledger (`--journal <path>`).
//!   * Loopback-only by default (`127.0.0.1`); non-loopback requires explicit `--allow-non-loopback`
//!     and TLS termination (`stunnel`/`haproxy`/`nginx stream`) in front of the TCP listener.
//!   * Clean `WorkSource` abstraction (`local-regtest` now; ready for M2 Zebra RPC `getminingwork`).

use std::collections::{HashMap, HashSet};
use std::env;
use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tensorhash::asert::{next_difficulty_asert, AsertAnchor};
use tensorhash::emission::{subsidy_split, COIN};
use tensorhash::header::{
    compact_to_target_canonical, difficulty_to_compact, TensorHashHeader, HEADER_VERSION_V1,
};
use tensorhash::lwma::difficulty_to_target_le;
use tensorhash::network_params::{ASERT_HALFLIFE_SECS, TARGET_BLOCK_TIME_SECS};
use tensorhash::stratum::{
    constant_time_eq, escape_json_str, parse_stratum_request, read_bounded_line,
    validate_testnet_worker, validate_worker_name, BoundedDedupCache, ShareLedger, SubmitBucket,
    DEFAULT_MAX_DEDUP_ENTRIES, MAX_STRATUM_LINE_BYTES,
};
use tensorhash::zebra_rpc::{BlockTemplate, RpcConfig, SubmitOutcome, ZebraRpcClient};
use tensorhash::{meets_target, EpochDataset, Params};

const CLIENT_OUTBOX_CAPACITY: usize = 64;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT_SECS: u64 = 10;
const MAX_CONSECUTIVE_INVALID: u32 = 16;
const SUBMIT_RETRY_COOLDOWN: Duration = Duration::from_secs(2);
const BLOCK_SUBMIT_QUEUE_CAPACITY: usize = 1;

type RpcParent = (u64, [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RpcParentState {
    InFlight,
    Accepted,
    RetryAfter(Instant),
}

#[derive(Default)]
struct RpcBlockSubmissions(Mutex<HashMap<RpcParent, RpcParentState>>);

#[derive(Debug, PartialEq, Eq)]
enum QueueBlockError {
    Parent(RpcParentState),
    Full,
    Disconnected,
}

impl RpcBlockSubmissions {
    fn try_enqueue<T>(
        &self,
        parent: RpcParent,
        now: Instant,
        tx: &SyncSender<T>,
        candidate: T,
    ) -> Result<(), QueueBlockError> {
        let mut parents = self.0.lock().unwrap();
        if parents.len() > 64 {
            let min_height = parent.0.saturating_sub(16);
            parents.retain(|(height, _), state| match *state {
                RpcParentState::InFlight => true,
                RpcParentState::Accepted => *height >= min_height,
                RpcParentState::RetryAfter(until) => until > now,
            });
        }
        if let Some(&state) = parents.get(&parent) {
            if !matches!(state, RpcParentState::RetryAfter(until) if now >= until) {
                return Err(QueueBlockError::Parent(state));
            }
        }
        // The worker can receive immediately, but cannot complete or cancel
        // the reservation before this non-blocking send installs it.
        match tx.try_send(candidate) {
            Ok(()) => {
                parents.insert(parent, RpcParentState::InFlight);
                Ok(())
            }
            Err(TrySendError::Full(_)) => Err(QueueBlockError::Full),
            Err(TrySendError::Disconnected(_)) => Err(QueueBlockError::Disconnected),
        }
    }

    fn complete(&self, parent: RpcParent, now: Instant, result: &Result<SubmitOutcome, String>) {
        let state = match result {
            Ok(SubmitOutcome::Accepted | SubmitOutcome::Duplicate) => RpcParentState::Accepted,
            _ => RpcParentState::RetryAfter(now + SUBMIT_RETRY_COOLDOWN),
        };
        self.0.lock().unwrap().insert(parent, state);
    }

    fn cancel(&self, parent: RpcParent) {
        self.0.lock().unwrap().remove(&parent);
    }
}

#[derive(Clone)]
struct Job {
    job_id: String,
    height: u64,
    header_template: TensorHashHeader,
    header_hash: [u8; 32],
    share_target: [u8; 32],
    block_target: [u8; 32],
    share_diff: u128,
    block_diff: u128,
    rpc_template: Option<Arc<BlockTemplate>>,
}

struct RpcBlockCandidate {
    job: Job,
    worker: String,
    nonce: u64,
    found_at: i64,
    block_id: [u8; 32],
    pow_hex: String,
    verify_us: u64,
}

/// Self-contained local regtest block producer using canonical 116-byte `TensorHashHeader`s.
struct LocalRegtestWorkSource;

impl LocalRegtestWorkSource {
    fn build_template(
        &self,
        height: u64,
        prev_block_id: [u8; 32],
        timestamp: i64,
        block_diff: u128,
    ) -> (TensorHashHeader, [u8; 32], [u8; 32]) {
        let bits = difficulty_to_compact(block_diff);
        let block_target = compact_to_target_canonical(bits)
            .unwrap_or_else(|_| difficulty_to_target_le(block_diff));

        let mut hm = blake3::Hasher::new();
        hm.update(b"TensorCash-Regtest-Merkle");
        hm.update(&prev_block_id);
        hm.update(&height.to_le_bytes());
        hm.update(&timestamp.to_le_bytes());
        let merkle_root = *hm.finalize().as_bytes();

        let mut hc = blake3::Hasher::new();
        hc.update(b"TensorCash-Regtest-Commitments");
        hc.update(&merkle_root);
        hc.update(&height.to_le_bytes());
        let block_commitments = *hc.finalize().as_bytes();

        let header = TensorHashHeader {
            version: HEADER_VERSION_V1,
            prev_block_id,
            merkle_root,
            block_commitments,
            time: timestamp.max(1) as u32,
            bits,
            nonce: 0,
        };
        let header_hash = header.header_hash();
        (header, header_hash, block_target)
    }
}

struct ChainState {
    height: u64,
    prev_block_id: [u8; 32],
    asert_anchor: AsertAnchor,
    current_job: Job,
    recent_jobs: HashMap<String, Job>,
    seen_shares: BoundedDedupCache,
    epoch_dataset: Option<Arc<EpochDataset>>,
    blocks_found: u64,
    total_minted_atomic: u64,
    total_dev_atomic: u64,
    worker_shares: HashMap<String, u64>,
    worker_share_work: HashMap<String, u128>,
    last_rpc_fingerprint: Option<(u64, [u8; 32], [u8; 32], u32, u32)>,
    /// Blocks accepted by `submitblock`, reconciled against `getblockhash(height)` to distinguish
    /// active best-chain blocks from side-chain / orphaned siblings.
    submitted_rpc_blocks: Vec<(u64, [u8; 32])>,
}

struct PoolStats {
    accepted_shares: AtomicU64,
    accepted_work: AtomicU64,
    rejected_shares: AtomicU64,
    stale_shares: AtomicU64,
    duplicate_shares: AtomicU64,
    busy_rejections: AtomicU64,
    rate_limited_submits: AtomicU64,
    blocks_found: AtomicU64,
    blocks_submitted: AtomicU64,
    blocks_submit_ok: AtomicU64,
    blocks_mainchain: AtomicU64,
    blocks_orphaned: AtomicU64,
    blocks_rejected: AtomicU64,
    node_tip_height: AtomicU64,
    active_connections: AtomicU64,
    rejected_connections: AtomicU64,
    total_verify_us: AtomicU64,
    verify_count: AtomicU64,
    started_at: Instant,
}

/// Bounded verification concurrency limiter so invalid-share floods cannot exhaust CPU.
struct VerifyGate {
    limit: usize,
    state: Mutex<VerifyState>,
    cvar: Condvar,
}

#[derive(Default)]
struct VerifyState {
    inflight: usize,
    paused: bool,
}

struct VerifyPermit<'a> {
    gate: &'a VerifyGate,
}

struct VerifyPause<'a> {
    gate: &'a VerifyGate,
}

impl VerifyGate {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            state: Mutex::default(),
            cvar: Condvar::new(),
        }
    }

    fn try_acquire(&self, timeout: Duration) -> Option<VerifyPermit<'_>> {
        let state = self.state.lock().unwrap();
        let (mut state, _) = self
            .cvar
            .wait_timeout_while(state, timeout, |s| !s.paused && s.inflight >= self.limit)
            .unwrap();
        if state.paused || state.inflight >= self.limit {
            return None;
        }
        state.inflight += 1;
        Some(VerifyPermit { gate: self })
    }

    /// The caller has published `None` and dropped the chain lock. Every
    /// verifier holds a permit until its dataset Arc has been dropped.
    fn pause_and_drain(&self) -> VerifyPause<'_> {
        let mut state = self.state.lock().unwrap();
        assert!(!state.paused, "epoch transitions must be serialized");
        state.paused = true;
        self.cvar.notify_all();
        let _state = self.cvar.wait_while(state, |s| s.inflight != 0).unwrap();
        VerifyPause { gate: self }
    }
}

impl Drop for VerifyPermit<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        state.inflight -= 1;
        if state.paused && state.inflight == 0 {
            self.gate.cvar.notify_all();
        } else if !state.paused {
            self.gate.cvar.notify_one();
        }
    }
}

impl Drop for VerifyPause<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        state.paused = false;
        self.gate.cvar.notify_all();
    }
}

struct PoolConfig {
    max_connections: u64,
    max_conns_per_ip: u64,
    max_submits_per_sec: u32,
    require_testnet_p2pkh: bool,
    read_timeout: Duration,
    auth_token: Option<String>,
    enforce_prefix: bool,
    journal_path: Option<PathBuf>,
}

struct PoolContext {
    params: Params,
    config: PoolConfig,
    share_diff: u128,
    local_work: LocalRegtestWorkSource,
    rpc_client: Option<Arc<ZebraRpcClient>>,
    rpc_submit_tx: Option<SyncSender<RpcBlockCandidate>>,
    rpc_poll_kick: Option<SyncSender<()>>,
    // Serialize fetch -> apply -> broadcast across the poller and post-submit refresh.
    rpc_refresh: Mutex<()>,
    rpc_submissions: RpcBlockSubmissions,
    chain: RwLock<ChainState>,
    ledger: Mutex<Option<ShareLedger>>,
    verify_gate: VerifyGate,
    stats: PoolStats,
    next_conn_id: AtomicU64,
    next_prefix: AtomicU64,
    next_job_seq: AtomicU64,
    /// Maps connection ID -> bounded non-blocking outbound queue sender.
    subscribers: Mutex<HashMap<u64, SyncSender<String>>>,
    connected_ips: Mutex<HashMap<IpAddr, u64>>,
}

impl PoolContext {
    fn mode_name(&self) -> &'static str {
        if self.rpc_client.is_some() {
            "zebra-rpc"
        } else {
            "local-regtest-asert"
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

/// Ensure a share target is never stricter than the network block target (critical on low-diff regtest).
fn effective_share_target(
    configured_share_diff: u128,
    block_diff: u128,
    block_target: [u8; 32],
) -> (u128, [u8; 32]) {
    if configured_share_diff >= block_diff {
        (block_diff.max(1), block_target)
    } else {
        (
            configured_share_diff.max(1),
            difficulty_to_target_le(configured_share_diff.max(1)),
        )
    }
}

fn build_job_from_rpc_template(
    seq: u64,
    tpl: BlockTemplate,
    configured_share_diff: u128,
) -> Result<Job, String> {
    let hdr = tpl.header_template();
    let header_hash = hdr.header_hash();
    let block_target = tpl.target_le()?;
    let block_diff = tpl.approx_difficulty().max(1);
    let (eff_share_diff, share_target) =
        effective_share_target(configured_share_diff, block_diff, block_target);

    Ok(Job {
        job_id: format!("{:08x}", seq),
        height: tpl.height,
        header_template: hdr,
        header_hash,
        share_target,
        block_target,
        share_diff: eff_share_diff,
        block_diff,
        rpc_template: Some(Arc::new(tpl)),
    })
}

/// Remove the chain's strong reference before allocating a different epoch.
/// In-flight references are released by draining VerifyGate outside the chain lock.
fn evict_epoch_dataset(slot: &mut Option<Arc<EpochDataset>>, next_epoch: u64) -> Option<u64> {
    let current = slot
        .as_ref()
        .expect("roller owns the current dataset")
        .epoch();
    if current == next_epoch {
        return None;
    }
    drop(slot.take());
    Some(current)
}

/// Apply a newly polled template. The caller holds `rpc_refresh` from before
/// fetch until after broadcast, so a slow refresh cannot install an older job.
fn apply_rpc_template(ctx: &PoolContext, tpl: BlockTemplate) -> Option<(Job, bool)> {
    let fp = tpl.fingerprint();
    {
        let st = ctx.chain.read().unwrap();
        if st.last_rpc_fingerprint == Some(fp) {
            return None;
        }
    }

    // A malformed RPC response must not evict the current working dataset.
    let seq = ctx.next_job_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let next_job = match build_job_from_rpc_template(seq, tpl.clone(), ctx.share_diff) {
        Ok(j) => j,
        Err(e) => {
            eprintln!(
                "[rpc] ignoring invalid template at height {}: {e}",
                tpl.height
            );
            return None;
        }
    };
    let need_epoch = ctx.params.epoch_from_height(tpl.height);
    let evicted = {
        let mut st = ctx.chain.write().unwrap();
        evict_epoch_dataset(&mut st.epoch_dataset, need_epoch)
    };
    let pause = evicted.map(|old| {
        println!(
            "[rpc] rolling EpochDataset {old} -> {need_epoch} for height {}...",
            tpl.height
        );
        ctx.verify_gate.pause_and_drain()
    });
    let rolled_ds = pause
        .as_ref()
        .map(|_| Arc::new(EpochDataset::generate(ctx.params, need_epoch)));

    let clean_jobs = {
        let mut st = ctx.chain.write().unwrap();
        let clean = st.height != tpl.height || st.prev_block_id != tpl.prev_block_id;
        if let Some(ds) = rolled_ds {
            st.epoch_dataset = Some(ds);
        }
        st.height = tpl.height;
        st.prev_block_id = tpl.prev_block_id;
        st.last_rpc_fingerprint = Some(fp);
        st.current_job = next_job.clone();
        if clean {
            // Tip height or prev_block_id changed: immediately evict all prior-tip jobs so
            // queued/in-flight shares for the old block fail fast as `stale_job` before CPU PoW.
            st.recent_jobs.clear();
        }
        st.recent_jobs
            .insert(next_job.job_id.clone(), next_job.clone());
        if st.recent_jobs.len() > 8 {
            st.recent_jobs.retain(|_, j| {
                j.height == tpl.height && j.header_template.prev_block_id == tpl.prev_block_id
            });
            while st.recent_jobs.len() > 8 {
                if let Some(oldest_key) = st
                    .recent_jobs
                    .keys()
                    .filter(|k| k.as_str() != next_job.job_id.as_str())
                    .min()
                    .cloned()
                {
                    st.recent_jobs.remove(&oldest_key);
                } else {
                    break;
                }
            }
        }
        let active_ids: HashSet<String> = st.recent_jobs.keys().cloned().collect();
        st.seen_shares.retain_jobs(&active_ids);
        clean
    };

    drop(pause);

    println!(
        "[rpc] template height={} job={} bits={:08x} diff={} share_diff={} txs={} clean={}",
        next_job.height,
        next_job.job_id,
        next_job.header_template.bits,
        next_job.block_diff,
        next_job.share_diff,
        tpl.txs.len() + 1,
        clean_jobs
    );
    Some((next_job, clean_jobs))
}

/// Reconcile blocks accepted by `submitblock` against `zebrad`'s active best chain
/// (`getblockcount` + `getblockhash(h)`), cleanly separating main-chain blocks from siblings/orphans.
fn reconcile_rpc_chain_status(ctx: &PoolContext, rpc: &ZebraRpcClient) {
    if let Ok(tip) = rpc.get_block_count() {
        ctx.stats.node_tip_height.store(tip, Ordering::Relaxed);
        let snapshot: Vec<(u64, [u8; 32])> = {
            let st = ctx.chain.read().unwrap();
            st.submitted_rpc_blocks.clone()
        };
        if snapshot.is_empty() {
            return;
        }
        let mut mainchain = 0u64;
        let mut orphaned = 0u64;
        let mut cache: HashMap<u64, Option<[u8; 32]>> = HashMap::new();
        for (h, bid) in snapshot {
            if h > tip {
                continue;
            }
            let best_at_h = *cache
                .entry(h)
                .or_insert_with(|| rpc.get_block_hash_internal(h).ok());
            if let Some(best_bid) = best_at_h {
                if best_bid == bid {
                    mainchain += 1;
                } else {
                    orphaned += 1;
                }
            }
        }
        ctx.stats
            .blocks_mainchain
            .store(mainchain, Ordering::Relaxed);
        ctx.stats.blocks_orphaned.store(orphaned, Ordering::Relaxed);
    }
}

fn run_rpc_submitter(
    ctx: Arc<PoolContext>,
    rpc: Arc<ZebraRpcClient>,
    rx: Receiver<RpcBlockCandidate>,
) {
    while let Ok(candidate) = rx.recv() {
        submit_rpc_block(&ctx, &rpc, candidate);
    }
}

fn submit_rpc_block(ctx: &PoolContext, rpc: &ZebraRpcClient, candidate: RpcBlockCandidate) {
    let RpcBlockCandidate {
        job,
        worker,
        nonce,
        found_at,
        block_id,
        pow_hex,
        verify_us,
    } = candidate;
    let parent_key = (job.height, job.header_template.prev_block_id);
    // A queued candidate may have been superseded while the worker was busy.
    let current_parent = {
        let st = ctx.chain.read().unwrap();
        (st.height, st.prev_block_id)
    };
    let Some(tpl) = job
        .rpc_template
        .as_ref()
        .filter(|_| parent_key == current_parent)
    else {
        ctx.rpc_submissions.cancel(parent_key);
        return;
    };

    let block_hex = tpl.assemble_block_hex(nonce);
    let solved_bid_hex = to_hex(&block_id);
    ctx.stats.blocks_submitted.fetch_add(1, Ordering::Relaxed);
    // No Stratum, chain, refresh, ledger, or reservation lock is held over submitblock.
    let result = rpc.submit_block(&block_hex);
    ctx.rpc_submissions
        .complete(parent_key, Instant::now(), &result);
    match result {
        Ok(SubmitOutcome::Accepted) => {
            let split = subsidy_split(job.height);
            ctx.stats.blocks_submit_ok.fetch_add(1, Ordering::Relaxed);
            ctx.stats.blocks_found.fetch_add(1, Ordering::Relaxed);
            {
                let mut st = ctx.chain.write().unwrap();
                st.blocks_found += 1;
                st.total_minted_atomic = st.total_minted_atomic.saturating_add(split.total);
                st.total_dev_atomic = st.total_dev_atomic.saturating_add(split.dev_fund);
                st.submitted_rpc_blocks.push((job.height, block_id));
            }
            println!(
                    "[BLOCK-RPC] SUBMIT-OK height={} worker={} nonce={:016x} block_id={}.. pow={}.. reward={:.4} TNC (dev={:.4}) verify={}us",
                    job.height,
                    worker,
                    nonce,
                    &solved_bid_hex[..12],
                    &pow_hex[..12],
                    split.total as f64 / COIN as f64,
                    split.dev_fund as f64 / COIN as f64,
                    verify_us
                );

            // Immediately fetch next template so miners switch within milliseconds
            let mut next_diff_for_ledger = job.block_diff;
            for _ in 0..4 {
                let refresh = ctx.rpc_refresh.lock().unwrap();
                if let Ok(next_tpl) = rpc.get_block_template() {
                    if next_tpl.height > job.height
                        || next_tpl.prev_block_id != job.header_template.prev_block_id
                    {
                        next_diff_for_ledger = next_tpl.approx_difficulty();
                        if let Some((nj, clean)) = apply_rpc_template(ctx, next_tpl) {
                            broadcast_job(ctx, &nj, clean);
                        }
                        break;
                    }
                }
                drop(refresh);
                thread::sleep(Duration::from_millis(25));
            }
            if let Some(ref mut ledger) = *ctx.ledger.lock().unwrap() {
                if let Err(e) = ledger.record_block(
                    found_at,
                    &worker,
                    &job.job_id,
                    job.height,
                    nonce,
                    job.block_diff,
                    next_diff_for_ledger,
                    split.total,
                    split.dev_fund,
                    &solved_bid_hex,
                    &pow_hex,
                ) {
                    eprintln!("[ledger] ERROR writing block: {e}");
                }
            }
            if let Some(ref kick) = ctx.rpc_poll_kick {
                let _ = kick.try_send(());
            }
        }
        Ok(SubmitOutcome::Duplicate | SubmitOutcome::DuplicateInconclusive) => {
            println!(
                "[BLOCK-RPC] DUPLICATE height={} worker={} block_id={}..",
                job.height,
                worker,
                &solved_bid_hex[..12]
            );
            if let Some(ref kick) = ctx.rpc_poll_kick {
                let _ = kick.try_send(());
            }
        }
        Ok(SubmitOutcome::Inconclusive) => {
            println!(
                "[BLOCK-RPC] INCONCLUSIVE height={} worker={} block_id={}..",
                job.height,
                worker,
                &solved_bid_hex[..12]
            );
            if let Some(ref kick) = ctx.rpc_poll_kick {
                let _ = kick.try_send(());
            }
        }
        Ok(SubmitOutcome::Rejected(reason)) => {
            ctx.stats.blocks_rejected.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "[BLOCK-RPC] REJECTED height={} worker={} block_id={}.. reason={reason}",
                job.height,
                worker,
                &solved_bid_hex[..12]
            );
        }
        Err(e) => {
            ctx.stats.blocks_rejected.fetch_add(1, Ordering::Relaxed);
            eprintln!(
                "[BLOCK-RPC] SUBMIT ERROR height={} worker={}: {e}",
                job.height, worker
            );
        }
    }
}

fn run_rpc_poller(
    ctx: Arc<PoolContext>,
    rpc: Arc<ZebraRpcClient>,
    poll_rx: Receiver<()>,
    poll_interval: Duration,
) {
    println!(
        "[rpc] template poller started for {} (interval={}ms)",
        rpc.endpoint(),
        poll_interval.as_millis()
    );
    loop {
        let _ = poll_rx.recv_timeout(poll_interval);
        while poll_rx.try_recv().is_ok() {}

        {
            let _refresh = ctx.rpc_refresh.lock().unwrap();
            match rpc.get_block_template() {
                Ok(tpl) => {
                    if let Some((next_job, clean_jobs)) = apply_rpc_template(&ctx, tpl) {
                        broadcast_job(&ctx, &next_job, clean_jobs);
                    }
                }
                Err(e) => {
                    eprintln!("[rpc] getblocktemplate poll error: {e}");
                }
            }
        }
        reconcile_rpc_chain_status(&ctx, &rpc);
    }
}

fn format_notify(job: &Job, clean_jobs: bool) -> String {
    format!(
        "{{\"id\":null,\"method\":\"mining.notify\",\"params\":[\"{}\",\"{}\",\"{}\",\"{}\",\"{}\",\"{}\"]}}\n",
        job.job_id,
        job.height,
        to_hex(&job.header_hash),
        to_hex(&job.share_target),
        to_hex(&job.block_target),
        if clean_jobs { "true" } else { "false" }
    )
}

/// Non-blocking decoupled broadcast: snapshots channel senders under a short lock,
/// then delivers outside the lock. Disconnected or full (stalled) subscribers are pruned.
fn broadcast_job(ctx: &PoolContext, job: &Job, clean_jobs: bool) {
    let msg = format_notify(job, clean_jobs);
    let snapshot: Vec<(u64, SyncSender<String>)> = {
        let subs = ctx.subscribers.lock().unwrap();
        subs.iter().map(|(&id, tx)| (id, tx.clone())).collect()
    };

    let mut dead_ids = Vec::new();
    for (id, tx) in snapshot {
        match tx.try_send(msg.clone()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                dead_ids.push(id);
            }
        }
    }

    if !dead_ids.is_empty() {
        let mut subs = ctx.subscribers.lock().unwrap();
        for id in dead_ids {
            subs.remove(&id);
        }
    }
}

fn enqueue_reply(tx: &SyncSender<String>, msg: String) -> bool {
    tx.try_send(msg).is_ok()
}

fn reject_stale(ctx: &PoolContext, tx: &SyncSender<String>, id_raw: &str) {
    let resp = format!(
        "{{\"id\":{},\"result\":false,\"error\":[21,\"stale_job\",null]}}\n",
        id_raw
    );
    let _ = enqueue_reply(tx, resp);
    ctx.stats.stale_shares.fetch_add(1, Ordering::Relaxed);
    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
}

fn reject_busy(ctx: &PoolContext, tx: &SyncSender<String>, id_raw: &str) {
    let resp = format!(
        "{{\"id\":{},\"result\":false,\"error\":[25,\"server_busy\",null]}}\n",
        id_raw
    );
    let _ = enqueue_reply(tx, resp);
    ctx.stats.busy_rejections.fetch_add(1, Ordering::Relaxed);
    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
}

fn try_acquire_connection_slot(ctx: &PoolContext) -> bool {
    let mut cur = ctx.stats.active_connections.load(Ordering::Relaxed);
    loop {
        if cur >= ctx.config.max_connections {
            ctx.stats
                .rejected_connections
                .fetch_add(1, Ordering::Relaxed);
            return false;
        }
        match ctx.stats.active_connections.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Relaxed,
        ) {
            Ok(_) => return true,
            Err(actual) => cur = actual,
        }
    }
}

struct ConnectionSlot {
    ctx: Arc<PoolContext>,
    ip: Option<IpAddr>,
}
impl ConnectionSlot {
    fn acquire(ctx: &Arc<PoolContext>, ip: IpAddr) -> Option<Self> {
        let ip = if ctx.config.max_conns_per_ip == 0 {
            if !try_acquire_connection_slot(ctx) {
                return None;
            }
            None
        } else {
            let mut ips = ctx.connected_ips.lock().unwrap();
            let count = ips.get(&ip).copied().unwrap_or_default();
            if count >= ctx.config.max_conns_per_ip {
                ctx.stats
                    .rejected_connections
                    .fetch_add(1, Ordering::Relaxed);
                return None;
            }
            if !try_acquire_connection_slot(ctx) {
                return None;
            }
            ips.insert(ip, count + 1);
            Some(ip)
        };
        Some(Self {
            ctx: Arc::clone(ctx),
            ip,
        })
    }
}
impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        if let Some(ip) = self.ip {
            let mut ips = self.ctx.connected_ips.lock().unwrap();
            let count = ips.get_mut(&ip).expect("owned connection slot");
            *count -= 1;
            if *count == 0 {
                ips.remove(&ip);
            }
        }
        self.ctx
            .stats
            .active_connections
            .fetch_sub(1, Ordering::AcqRel);
    }
}

struct HandshakeReader {
    stream: TcpStream,
    deadline: Option<Instant>,
}
impl Read for HandshakeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(deadline) = self.deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(remaining))?;
        }
        self.stream.read(buf)
    }
}

fn handle_client(slot: ConnectionSlot, stream: TcpStream, peer: SocketAddr, accepted: Instant) {
    let ctx = &slot.ctx;
    let conn_id = ctx.next_conn_id.fetch_add(1, Ordering::Relaxed) + 1;
    println!("[pool] worker connected: conn={conn_id} peer={peer}");
    let _ = stream.set_nodelay(true);
    if stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).is_err()
        || stream
            .set_write_timeout(Some(Duration::from_secs(WRITE_TIMEOUT_SECS)))
            .is_err()
    {
        return;
    }
    let Ok(mut writer_stream) = stream.try_clone() else {
        return;
    };

    let (tx, rx) = mpsc::sync_channel::<String>(CLIENT_OUTBOX_CAPACITY);
    let Ok(writer_handle) = thread::Builder::new().spawn(move || {
        while let Ok(frame) = rx.recv() {
            if writer_stream.write_all(frame.as_bytes()).is_err() {
                break;
            }
            if writer_stream.flush().is_err() {
                break;
            }
        }
    }) else {
        return;
    };

    let mut reader = BufReader::new(HandshakeReader {
        stream,
        deadline: Some(accepted + HANDSHAKE_TIMEOUT),
    });
    let mut subscribed_prefix: Option<u16> = None;
    let mut authorized_worker: Option<String> = None;
    let mut consecutive_invalid: u32 = 0;
    let mut submits = SubmitBucket::new(ctx.config.max_submits_per_sec, accepted);

    loop {
        if reader
            .get_ref()
            .deadline
            .is_some_and(|d| Instant::now() >= d)
        {
            break;
        }
        let line = match read_bounded_line(&mut reader, MAX_STRATUM_LINE_BYTES) {
            Ok(Some(l)) => l,
            Ok(None) => break,
            Err(e) => {
                eprintln!("[pool] disconnect conn={conn_id} peer={peer}: {e}");
                break;
            }
        };

        if reader
            .get_ref()
            .deadline
            .is_some_and(|d| Instant::now() >= d)
        {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req = match parse_stratum_request(trimmed) {
            Ok(r) => r,
            Err(_) => {
                consecutive_invalid += 1;
                let resp = "{\"id\":null,\"result\":null,\"error\":[20,\"malformed_json\",null]}\n"
                    .to_string();
                let _ = enqueue_reply(&tx, resp);
                if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                    eprintln!(
                        "[pool] dropping conn={conn_id} peer={peer}: too many malformed frames"
                    );
                    break;
                }
                continue;
            }
        };

        let id_raw = req.id.to_json_raw();
        match req.method.as_str() {
            "mining.subscribe" => {
                let prefix = match subscribed_prefix {
                    Some(p) => p,
                    None => {
                        let p = (ctx.next_prefix.fetch_add(1, Ordering::Relaxed) & 0xFFFF) as u16;
                        let p = if p == 0 { 1 } else { p };
                        subscribed_prefix = Some(p);
                        ctx.subscribers.lock().unwrap().insert(conn_id, tx.clone());
                        p
                    }
                };
                let sub_id = format!("{:08x}", conn_id as u32);
                let resp = format!(
                    "{{\"id\":{},\"result\":[[\"mining.notify\",\"{}\"],\"{:04x}\"],\"error\":null}}\n",
                    id_raw, sub_id, prefix
                );
                if !enqueue_reply(&tx, resp) {
                    break;
                }
                let job = ctx.chain.read().unwrap().current_job.clone();
                if !enqueue_reply(&tx, format_notify(&job, true)) {
                    break;
                }
                consecutive_invalid = 0;
            }
            "mining.authorize" => {
                let worker = req.params.first().map(|s| s.as_str()).unwrap_or("");
                let pass = req.params.get(1).map(|s| s.as_str()).unwrap_or("");

                let worker_error = if ctx.config.require_testnet_p2pkh {
                    (!validate_testnet_worker(worker))
                        .then_some("worker must start with valid Testnet-0 tm... address")
                } else {
                    (!validate_worker_name(worker)).then_some("invalid_worker_name")
                };
                if let Some(reason) = worker_error {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[24,\"{reason}\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                }

                if let Some(ref required_token) = ctx.config.auth_token {
                    if !constant_time_eq(pass.as_bytes(), required_token.as_bytes()) {
                        consecutive_invalid += 1;
                        let resp = format!(
                            "{{\"id\":{},\"result\":false,\"error\":[24,\"invalid_auth_token\",null]}}\n",
                            id_raw
                        );
                        let _ = enqueue_reply(&tx, resp);
                        if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                            break;
                        }
                        continue;
                    }
                }

                authorized_worker = Some(worker.to_string());
                let resp = format!("{{\"id\":{},\"result\":true,\"error\":null}}\n", id_raw);
                if !enqueue_reply(&tx, resp) {
                    break;
                }
                consecutive_invalid = 0;
                println!("[pool] authorized conn={conn_id} worker='{worker}' peer={peer}");
            }
            "mining.submit" => {
                if !submits.allow(Instant::now()) {
                    ctx.stats
                        .rate_limited_submits
                        .fetch_add(1, Ordering::Relaxed);
                    if !enqueue_reply(&tx, format!("{{\"id\":{id_raw},\"result\":false,\"error\":[25,\"rate_limited\",null]}}\n")) { break; }
                    continue;
                }
                let (Some(session_worker), Some(_)) = (&authorized_worker, subscribed_prefix)
                else {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[24,\"unauthorized_worker\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                };

                if req.params.len() < 3 {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[20,\"malformed_params\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                }

                let worker = &req.params[0];
                if worker != session_worker {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[24,\"worker_session_mismatch\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                }

                let job_id = &req.params[1];
                let nonce_hex = req.params[2].trim_start_matches("0x");
                if nonce_hex.len() != 16 {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[20,\"invalid_nonce_length\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                }
                let Ok(nonce) = u64::from_str_radix(nonce_hex, 16) else {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[20,\"invalid_nonce_hex\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        break;
                    }
                    continue;
                };

                if ctx.config.enforce_prefix {
                    if let Some(expected_prefix) = subscribed_prefix {
                        let got_prefix = (nonce >> 48) as u16;
                        if got_prefix != expected_prefix {
                            consecutive_invalid += 1;
                            let resp = format!(
                                "{{\"id\":{},\"result\":false,\"error\":[20,\"wrong_worker_prefix\",null]}}\n",
                                id_raw
                            );
                            let _ = enqueue_reply(&tx, resp);
                            ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                            if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                                break;
                            }
                            continue;
                        }
                    }
                }

                // Do not queue CPU work, reserve a dedup key, or clone a dataset
                // while an epoch is rebuilding. Recheck under the lock after gating.
                let job_known = {
                    let st = ctx.chain.read().unwrap();
                    st.epoch_dataset
                        .as_ref()
                        .map(|_| st.recent_jobs.contains_key(job_id))
                };
                if job_known == Some(false) {
                    reject_stale(&ctx, &tx, &id_raw);
                    continue;
                }
                let permit =
                    job_known.and_then(|_| ctx.verify_gate.try_acquire(Duration::from_millis(250)));
                let Some(permit) = permit else {
                    reject_busy(&ctx, &tx, &id_raw);
                    continue;
                };
                let (job, dataset) = {
                    let mut st = ctx.chain.write().unwrap();
                    let Some(dataset) = st.epoch_dataset.as_ref() else {
                        reject_busy(&ctx, &tx, &id_raw);
                        continue;
                    };
                    let Some(job) =
                        st.recent_jobs.get(job_id).cloned().filter(|job| {
                            dataset.epoch() == ctx.params.epoch_from_height(job.height)
                        })
                    else {
                        reject_stale(&ctx, &tx, &id_raw);
                        continue;
                    };
                    let dataset = Arc::clone(dataset);
                    if !st.seen_shares.insert(job_id.clone(), nonce) {
                        let resp = format!(
                            "{{\"id\":{},\"result\":false,\"error\":[22,\"duplicate_share\",null]}}\n", id_raw
                        );
                        let _ = enqueue_reply(&tx, resp);
                        ctx.stats.duplicate_shares.fetch_add(1, Ordering::Relaxed);
                        ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    (job, dataset)
                };

                let t0 = Instant::now();
                let pow_hash = dataset.eval_cached(job.height, &job.header_hash, nonce);
                let verify_us = t0.elapsed().as_micros() as u64;
                drop(dataset);
                drop(permit);

                ctx.stats
                    .total_verify_us
                    .fetch_add(verify_us, Ordering::Relaxed);
                ctx.stats.verify_count.fetch_add(1, Ordering::Relaxed);

                if !meets_target(&pow_hash, &job.share_target) {
                    consecutive_invalid += 1;
                    let resp = format!(
                        "{{\"id\":{},\"result\":false,\"error\":[23,\"low_difficulty_share\",null]}}\n",
                        id_raw
                    );
                    let _ = enqueue_reply(&tx, resp);
                    ctx.stats.rejected_shares.fetch_add(1, Ordering::Relaxed);
                    println!(
                        "[pool] REJECT low_diff conn={conn_id} worker={worker} job={job_id} nonce={nonce:016x} verify={verify_us}us"
                    );
                    if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                        eprintln!("[pool] dropping conn={conn_id} worker={worker}: excessive low-diff shares");
                        break;
                    }
                    continue;
                }

                consecutive_invalid = 0;
                let now = unix_now();
                let pow_hex = to_hex(&pow_hash);

                // Persist share durably before crediting & acknowledging
                if let Some(ref mut ledger) = *ctx.ledger.lock().unwrap() {
                    if let Err(e) = ledger.record_share(
                        now,
                        worker,
                        job_id,
                        job.height,
                        nonce,
                        job.share_diff,
                        &pow_hex,
                    ) {
                        eprintln!("[ledger] ERROR writing share: {e}");
                    }
                }

                {
                    let mut st = ctx.chain.write().unwrap();
                    *st.worker_shares.entry(worker.clone()).or_insert(0) += 1;
                    *st.worker_share_work.entry(worker.clone()).or_insert(0) += job.share_diff;
                }

                let acc_cnt = ctx.stats.accepted_shares.fetch_add(1, Ordering::Relaxed) + 1;
                let work_add = job.share_diff.min(u64::MAX as u128) as u64;
                ctx.stats
                    .accepted_work
                    .fetch_add(work_add, Ordering::Relaxed);
                let is_block = meets_target(&pow_hash, &job.block_target);
                let resp = format!("{{\"id\":{},\"result\":true,\"error\":null}}\n", id_raw);
                if !enqueue_reply(&tx, resp) {
                    break;
                }

                if is_block {
                    let mut solved_hdr = job.header_template;
                    solved_hdr.nonce = nonce;
                    let solved_block_id = solved_hdr.block_id();
                    let solved_bid_hex = to_hex(&solved_block_id);

                    if let Some(tx) = ctx
                        .rpc_submit_tx
                        .as_ref()
                        .filter(|_| job.rpc_template.is_some())
                    {
                        let parent_key = (job.height, job.header_template.prev_block_id);
                        let candidate = RpcBlockCandidate {
                            job,
                            worker: worker.clone(),
                            nonce,
                            found_at: now,
                            block_id: solved_block_id,
                            pow_hex,
                            verify_us,
                        };
                        match ctx.rpc_submissions.try_enqueue(
                            parent_key,
                            Instant::now(),
                            tx,
                            candidate,
                        ) {
                            Ok(())
                            | Err(QueueBlockError::Parent(
                                RpcParentState::InFlight | RpcParentState::RetryAfter(_),
                            )) => {}
                            Err(QueueBlockError::Parent(RpcParentState::Accepted)) => {
                                println!(
                                    "[BLOCK-RPC] SKIP-SIBLING height={} worker={} block_id={}.. (already accepted on this parent)",
                                    parent_key.0, worker, &solved_bid_hex[..12]
                                );
                            }
                            Err(e) => eprintln!(
                                "[BLOCK-RPC] QUEUE ERROR height={} worker={}: {e:?}",
                                parent_key.0, worker
                            ),
                        }
                    } else {
                        let mut new_job_to_broadcast: Option<Job> = None;
                        let mut epoch_rollover = None;
                        let mut solved_record: Option<(u64, u64, u64, u128, u128)> = None;
                        {
                            let mut st = ctx.chain.write().unwrap();
                            if job.height == st.height {
                                let split = subsidy_split(st.height);
                                st.blocks_found += 1;
                                st.total_minted_atomic =
                                    st.total_minted_atomic.saturating_add(split.total);
                                st.total_dev_atomic =
                                    st.total_dev_atomic.saturating_add(split.dev_fund);
                                ctx.stats.blocks_found.fetch_add(1, Ordering::Relaxed);

                                // Deterministic integer ASERT (aserti3-2d, T=15s, tau=1800s)
                                let next_diff = next_difficulty_asert(
                                    st.asert_anchor,
                                    st.height,
                                    now,
                                    TARGET_BLOCK_TIME_SECS,
                                    ASERT_HALFLIFE_SECS,
                                )
                                .max(ctx.share_diff);
                                solved_record = Some((
                                    job.height,
                                    split.total,
                                    split.dev_fund,
                                    job.block_diff,
                                    next_diff,
                                ));

                                let next_height = st.height + 1;
                                let next_epoch = ctx.params.epoch_from_height(next_height);
                                if let Some(old) =
                                    evict_epoch_dataset(&mut st.epoch_dataset, next_epoch)
                                {
                                    epoch_rollover = Some((old, next_epoch));
                                }

                                let (next_tpl, next_hdr_hash, next_blk_target) = ctx
                                    .local_work
                                    .build_template(next_height, solved_block_id, now, next_diff);
                                let (eff_sdiff, eff_starget) = effective_share_target(
                                    ctx.share_diff,
                                    next_diff,
                                    next_blk_target,
                                );
                                let seq = ctx.next_job_seq.fetch_add(1, Ordering::Relaxed) + 1;
                                let next_job = Job {
                                    job_id: format!("{:08x}", seq),
                                    height: next_height,
                                    header_template: next_tpl,
                                    header_hash: next_hdr_hash,
                                    share_target: eff_starget,
                                    block_target: next_blk_target,
                                    share_diff: eff_sdiff,
                                    block_diff: next_diff,
                                    rpc_template: None,
                                };

                                st.height = next_height;
                                st.prev_block_id = solved_block_id;
                                st.current_job = next_job.clone();
                                // Block solved (`clean_jobs = true`): evict prior-height jobs immediately
                                // so in-flight shares for the closed block fail fast as `stale_job`.
                                st.recent_jobs.clear();
                                st.recent_jobs
                                    .insert(next_job.job_id.clone(), next_job.clone());
                                let active_ids: HashSet<String> =
                                    st.recent_jobs.keys().cloned().collect();
                                st.seen_shares.retain_jobs(&active_ids);

                                println!(
                                    "[BLOCK] height={} worker={} nonce={:016x} block_id={}.. pow={}.. reward={:.4} TNC (dev={:.4}) next_asert_diff={} verify={}us",
                                    job.height,
                                    worker,
                                    nonce,
                                    &solved_bid_hex[..12],
                                    &pow_hex[..12],
                                    split.total as f64 / COIN as f64,
                                    split.dev_fund as f64 / COIN as f64,
                                    next_diff,
                                    verify_us
                                );
                                new_job_to_broadcast = Some(next_job);
                            }
                        }

                        if let Some((old, next)) = epoch_rollover {
                            println!("[pool] rolling EpochDataset {old} -> {next}...");
                            let _pause = ctx.verify_gate.pause_and_drain();
                            let dataset = Arc::new(EpochDataset::generate(ctx.params, next));
                            ctx.chain.write().unwrap().epoch_dataset = Some(dataset);
                        }

                        if let Some((bh, total_a, dev_a, bdiff, next_bdiff)) = solved_record {
                            if let Some(ref mut ledger) = *ctx.ledger.lock().unwrap() {
                                if let Err(e) = ledger.record_block(
                                    now,
                                    worker,
                                    job_id,
                                    bh,
                                    nonce,
                                    bdiff,
                                    next_bdiff,
                                    total_a,
                                    dev_a,
                                    &solved_bid_hex,
                                    &pow_hex,
                                ) {
                                    eprintln!("[ledger] ERROR writing block: {e}");
                                }
                            }
                        }

                        if let Some(nj) = new_job_to_broadcast {
                            broadcast_job(&ctx, &nj, true);
                        }
                    }
                } else {
                    println!(
                        "[SHARE] #{} ACCEPTED worker={} job={} diff={} nonce={:016x} pow={}.. verify={}us",
                        acc_cnt,
                        worker,
                        job_id,
                        job.share_diff,
                        nonce,
                        &pow_hex[..12],
                        verify_us
                    );
                }
            }
            _ => {
                consecutive_invalid += 1;
                let resp = format!(
                    "{{\"id\":{},\"result\":null,\"error\":[20,\"unknown_method\",null]}}\n",
                    id_raw
                );
                let _ = enqueue_reply(&tx, resp);
                if consecutive_invalid >= MAX_CONSECUTIVE_INVALID {
                    break;
                }
            }
        }
        if subscribed_prefix.is_some()
            && authorized_worker.is_some()
            && reader.get_ref().deadline.is_some()
        {
            let reader = reader.get_mut();
            if reader.deadline.is_some_and(|d| Instant::now() >= d)
                || reader
                    .stream
                    .set_read_timeout(Some(ctx.config.read_timeout))
                    .is_err()
            {
                break;
            }
            reader.deadline = None;
        }
    }

    // Do not let queued notifications keep a timed-out pre-auth slot alive
    // while the peer is no longer reading.
    if reader
        .get_ref()
        .deadline
        .is_some_and(|deadline| Instant::now() >= deadline)
    {
        let _ = reader.get_ref().stream.shutdown(std::net::Shutdown::Both);
    }
    ctx.subscribers.lock().unwrap().remove(&conn_id);
    drop(tx);
    let _ = writer_handle.join();
    println!("[pool] worker disconnected: conn={conn_id} peer={peer}");
}

fn run_http_stats(ctx: Arc<PoolContext>, bind_addr: String) {
    let listener = match TcpListener::bind(&bind_addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[http] failed to bind {bind_addr}: {e}");
            return;
        }
    };
    println!("[http] telemetry listening on http://{bind_addr}/stats");
    for stream in listener.incoming().flatten() {
        let mut s = stream;
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 512];
        let _ = std::io::Read::read(&mut s, &mut buf);

        let accepted = ctx.stats.accepted_shares.load(Ordering::Relaxed);
        let accepted_work = ctx.stats.accepted_work.load(Ordering::Relaxed);
        let rejected = ctx.stats.rejected_shares.load(Ordering::Relaxed);
        let stale = ctx.stats.stale_shares.load(Ordering::Relaxed);
        let dup = ctx.stats.duplicate_shares.load(Ordering::Relaxed);
        let busy = ctx.stats.busy_rejections.load(Ordering::Relaxed);
        let limited = ctx.stats.rate_limited_submits.load(Ordering::Relaxed);
        let blocks = ctx.stats.blocks_found.load(Ordering::Relaxed);
        let blocks_sub = ctx.stats.blocks_submitted.load(Ordering::Relaxed);
        let blocks_submit_ok = ctx.stats.blocks_submit_ok.load(Ordering::Relaxed);
        let blocks_mainchain = ctx.stats.blocks_mainchain.load(Ordering::Relaxed);
        let blocks_orphaned = ctx.stats.blocks_orphaned.load(Ordering::Relaxed);
        let blocks_rej = ctx.stats.blocks_rejected.load(Ordering::Relaxed);
        let node_tip_height = ctx.stats.node_tip_height.load(Ordering::Relaxed);
        let conns = ctx.stats.active_connections.load(Ordering::Relaxed);
        let rej_conns = ctx.stats.rejected_connections.load(Ordering::Relaxed);
        let v_us = ctx.stats.total_verify_us.load(Ordering::Relaxed);
        let v_cnt = ctx.stats.verify_count.load(Ordering::Relaxed);
        let avg_verify_ms = if v_cnt > 0 {
            (v_us as f64 / v_cnt as f64) / 1000.0
        } else {
            0.0
        };
        let uptime_s = ctx.stats.started_at.elapsed().as_secs_f64();
        let (height, share_diff_cur, block_diff, minted, dev, dedup_len, workers_cnt) = {
            let st = ctx.chain.read().unwrap();
            (
                st.height,
                st.current_job.share_diff,
                st.current_job.block_diff,
                st.total_minted_atomic as f64 / COIN as f64,
                st.total_dev_atomic as f64 / COIN as f64,
                st.seen_shares.len(),
                st.worker_shares.len(),
            )
        };
        let est_nonces_per_s = if uptime_s > 0.1 {
            (accepted_work as f64) / uptime_s
        } else {
            0.0
        };

        let journal_str = ctx
            .config
            .journal_path
            .as_ref()
            .map(|p| escape_json_str(&p.display().to_string()))
            .unwrap_or_else(|| "none".to_string());

        let body = format!(
            "{{\"mode\":\"{}\",\"profile\":\"{}\",\"daa\":\"aserti3-2d\",\"target_spacing_secs\":{},\"asert_halflife_secs\":{},\"height\":{},\"node_tip_height\":{},\"blocks_found\":{},\"blocks_submitted\":{},\"blocks_submit_ok\":{},\"blocks_mainchain\":{},\"blocks_orphaned\":{},\"blocks_rejected\":{},\"active_workers\":{},\"known_workers\":{},\"max_connections\":{},\"rejected_connections\":{},\"accepted_shares\":{},\"rejected_shares\":{},\"stale_shares\":{},\"duplicate_shares\":{},\"busy_rejections\":{},\"rate_limited_submits\":{},\"dedup_cache_entries\":{},\"share_diff\":{},\"block_diff\":{},\"avg_verify_ms\":{:.3},\"est_nonces_per_s\":{:.1},\"total_minted_tnc\":{:.4},\"total_dev_fund_tnc\":{:.4},\"journal\":\"{}\",\"uptime_sec\":{:.1}}}\n",
            ctx.mode_name(),
            ctx.params.name,
            TARGET_BLOCK_TIME_SECS,
            ASERT_HALFLIFE_SECS,
            height,
            node_tip_height,
            blocks,
            blocks_sub,
            blocks_submit_ok,
            blocks_mainchain,
            blocks_orphaned,
            blocks_rej,
            conns,
            workers_cnt,
            ctx.config.max_connections,
            rej_conns,
            accepted,
            rejected,
            stale,
            dup,
            busy,
            limited,
            dedup_len,
            share_diff_cur,
            block_diff,
            avg_verify_ms,
            est_nonces_per_s,
            minted,
            dev,
            journal_str,
            uptime_s
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(resp.as_bytes());
    }
}

fn is_loopback_bind(addr: &str) -> bool {
    if let Ok(sa) = addr.parse::<SocketAddr>() {
        return sa.ip().is_loopback();
    }
    addr.starts_with("localhost:")
}

fn config_error(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut bind = "127.0.0.1:3333".to_string();
    let mut http_bind = "127.0.0.1:3334".to_string();
    let mut profile = Params::MAINNET;
    let mut share_diff: u128 = 65_536;
    let mut block_diff: u128 = 262_144;
    let mut max_connections: u64 = 128;
    let mut max_conns_per_ip = 0u64;
    let mut max_submits_per_sec = 10u32;
    let mut require_testnet_p2pkh = false;
    let mut max_verify_inflight: usize = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut read_timeout_sec: u64 = 120;
    let mut auth_token: Option<String> = None;
    let mut enforce_prefix = true;
    let mut allow_non_loopback = false;
    let mut journal_path: Option<PathBuf> = None;
    let mut node_rpc: Option<String> = None;
    let mut rpc_user: Option<String> = None;
    let mut rpc_pass: Option<String> = None;
    let mut poll_ms: u64 = 500;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--bind" if i + 1 < args.len() => {
                bind = args[i + 1].clone();
                i += 2;
            }
            "--http" if i + 1 < args.len() => {
                http_bind = args[i + 1].clone();
                i += 2;
            }
            "--profile" if i + 1 < args.len() => {
                profile = if args[i + 1].eq_ignore_ascii_case("TINY") {
                    Params::TINY
                } else {
                    Params::MAINNET
                };
                i += 2;
            }
            "--share-diff" if i + 1 < args.len() => {
                share_diff = args[i + 1].parse().unwrap_or(65_536).max(1);
                i += 2;
            }
            "--block-diff" if i + 1 < args.len() => {
                block_diff = args[i + 1].parse().unwrap_or(262_144).max(1);
                i += 2;
            }
            "--max-connections" if i + 1 < args.len() => {
                max_connections = args[i + 1].parse().unwrap_or(128).max(1);
                i += 2;
            }
            "--max-verify-inflight" if i + 1 < args.len() => {
                max_verify_inflight = args[i + 1].parse().unwrap_or(4).max(1);
                i += 2;
            }
            "--read-timeout-sec" if i + 1 < args.len() => {
                read_timeout_sec = args[i + 1].parse().unwrap_or(120).max(5);
                i += 2;
            }
            "--max-conns-per-ip" => {
                max_conns_per_ip =
                    args.get(i + 1)
                        .and_then(|x| x.parse().ok())
                        .unwrap_or_else(|| {
                            config_error("--max-conns-per-ip needs a nonnegative integer")
                        });
                i += 2;
            }
            "--max-submits-per-sec" => {
                max_submits_per_sec = args
                    .get(i + 1)
                    .and_then(|x| x.parse().ok())
                    .filter(|&x| x != 0)
                    .unwrap_or_else(|| {
                        config_error("--max-submits-per-sec needs a positive integer")
                    });
                i += 2;
            }
            "--require-testnet-p2pkh" => {
                require_testnet_p2pkh = true;
                i += 1;
            }
            "--auth-token" if i + 1 < args.len() => {
                auth_token = Some(args[i + 1].clone());
                i += 2;
            }
            "--journal" if i + 1 < args.len() => {
                journal_path = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--node-rpc" if i + 1 < args.len() => {
                node_rpc = Some(args[i + 1].clone());
                i += 2;
            }
            "--rpc-user" if i + 1 < args.len() => {
                rpc_user = Some(args[i + 1].clone());
                i += 2;
            }
            "--rpc-pass" if i + 1 < args.len() => {
                rpc_pass = Some(args[i + 1].clone());
                i += 2;
            }
            "--poll-ms" if i + 1 < args.len() => {
                poll_ms = args[i + 1].parse().unwrap_or(500).clamp(50, 10_000);
                i += 2;
            }
            "--no-enforce-prefix" => {
                enforce_prefix = false;
                i += 1;
            }
            "--allow-non-loopback" => {
                allow_non_loopback = true;
                i += 1;
            }
            "--help" | "-h" => {
                println!(
                    "TensorCash Hardened Stratum Pool (v1.2 / ASERT 15s / Zebra RPC)\n\
                     Options:\n\
                       --bind <addr:port>          Stratum bind (default 127.0.0.1:3333)\n\
                       --http <addr:port>          Telemetry HTTP bind (default 127.0.0.1:3334)\n\
                       --node-rpc <host:port>      Connect to live zebrad JSON-RPC (getblocktemplate/submitblock)\n\
                       --rpc-user <user>           Optional RPC Basic auth username\n\
                       --rpc-pass <pass>           Optional RPC Basic auth password\n\
                       --poll-ms <ms>              RPC template poll interval in ms (default 500)\n\
                       --profile <MAINNET|TINY>    PoW profile (default MAINNET)\n\
                       --share-diff <u128>         Share difficulty (default 65536; clamped <= block_diff)\n\
                       --block-diff <u128>         Initial local-regtest block difficulty (default 262144)\n\
                       --max-connections <N>       Concurrent TCP cap (default 128)\n\
                       --max-verify-inflight <N>   Max parallel PoW verifications (default CPUs)\n\
                       --max-submits-per-sec <N>  Per-connection rate (default 10, burst 25)\n\
                       --max-conns-per-ip <N>     Direct per-IP cap (default 0, disabled)\n\
                       --require-testnet-p2pkh    Require a canonical tm address in worker name\n\
                       --read-timeout-sec <S>      Per-socket idle read deadline (default 120)\n\
                       --auth-token <secret>       Optional password required in mining.authorize\n\
                       --journal <path.jsonl>      Persistent fsync share/block accounting ledger\n\
                       --no-enforce-prefix         Allow arbitrary upper-16-bit nonce prefixes\n\
                       --allow-non-loopback        Permit non-loopback bind (use behind TLS proxy)"
                );
                return;
            }
            _ => i += 1,
        }
    }

    if (!is_loopback_bind(&bind) || !is_loopback_bind(&http_bind)) && !allow_non_loopback {
        eprintln!(
            "[pool] REFUSING non-loopback bind (stratum={bind}, http={http_bind}) without --allow-non-loopback.\n\
             [pool] For external access, terminate TLS in front of Stratum (stunnel/haproxy/nginx) and isolate HTTP telemetry."
        );
        std::process::exit(2);
    }

    let (mut ledger_opt, recovered) = match journal_path {
        Some(ref p) => match ShareLedger::open_and_recover(p) {
            Ok((ledger, rec)) => {
                println!(
                    "[ledger] opened {} (recovered: {} shares, {} blocks, {} workers)",
                    ledger.path().display(),
                    rec.accepted_shares,
                    rec.blocks_found,
                    rec.worker_shares.len()
                );
                (Some(ledger), rec)
            }
            Err(e) => {
                eprintln!("[ledger] FATAL cannot open {}: {e}", p.display());
                std::process::exit(1);
            }
        },
        None => (None, Default::default()),
    };

    let now = unix_now();
    let local_work = LocalRegtestWorkSource;
    let init_job_seq = recovered.blocks_found + 1;

    let (
        rpc_client_opt,
        poll_pair_opt,
        init_height,
        init_prev_bid,
        asert_anchor,
        job1,
        init_rpc_fp,
    ) = if let Some(endpoint) = node_rpc {
        let rpc = match ZebraRpcClient::new(RpcConfig {
            endpoint,
            rpc_user,
            rpc_pass,
            timeout: Duration::from_secs(15),
        }) {
            Ok(c) => Arc::new(c),
            Err(e) => {
                eprintln!("[rpc] FATAL: {e}");
                std::process::exit(1);
            }
        };

        let mut init_tpl = None;
        for attempt in 1..=30 {
            match rpc.get_block_template() {
                Ok(t) => {
                    init_tpl = Some(t);
                    break;
                }
                Err(e) => {
                    if attempt == 1 || attempt % 5 == 0 {
                        eprintln!(
                            "[rpc] waiting for zebrad at {} (attempt {attempt}/30): {e}",
                            rpc.endpoint()
                        );
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            }
        }
        let tpl = init_tpl.unwrap_or_else(|| {
            eprintln!(
                "[rpc] FATAL: could not fetch initial getblocktemplate from {}",
                rpc.endpoint()
            );
            std::process::exit(1);
        });
        let fp = tpl.fingerprint();
        let h = tpl.height;
        let prev = tpl.prev_block_id;
        let bdiff = tpl.approx_difficulty().max(1);
        let j1 = build_job_from_rpc_template(init_job_seq, tpl, share_diff).unwrap_or_else(|e| {
            eprintln!("[rpc] FATAL: invalid initial template: {e}");
            std::process::exit(1);
        });
        let anchor = AsertAnchor {
            height: h.saturating_sub(1),
            timestamp: now,
            difficulty: bdiff,
        };
        let (kick_tx, kick_rx) = mpsc::sync_channel::<()>(8);
        (
            Some(rpc),
            Some((kick_tx, kick_rx)),
            h,
            prev,
            anchor,
            j1,
            Some(fp),
        )
    } else {
        let init_height = recovered.last_block_height.map(|h| h + 1).unwrap_or(1);
        let init_prev_bid = recovered.last_block_id.unwrap_or([0u8; 32]);

        let asert_anchor = match (
            recovered.anchor_height,
            recovered.anchor_timestamp,
            recovered.anchor_difficulty,
        ) {
            (Some(ah), Some(at), Some(ad)) => AsertAnchor {
                height: ah,
                timestamp: at,
                difficulty: ad.max(share_diff),
            },
            _ => {
                let anchor = AsertAnchor {
                    height: init_height.saturating_sub(1),
                    timestamp: recovered
                        .last_block_time
                        .unwrap_or(now - TARGET_BLOCK_TIME_SECS),
                    difficulty: recovered
                        .last_block_diff
                        .unwrap_or(block_diff)
                        .max(share_diff),
                };
                if let Some(ref mut ledger) = ledger_opt {
                    if let Err(e) =
                        ledger.record_anchor(anchor.height, anchor.timestamp, anchor.difficulty)
                    {
                        eprintln!("[ledger] ERROR writing ASERT anchor: {e}");
                    }
                }
                anchor
            }
        };

        let init_block_diff = if let Some(next_d) = recovered.last_next_block_diff {
            next_d.max(share_diff)
        } else if let (Some(last_h), Some(last_ts)) =
            (recovered.last_block_height, recovered.last_block_time)
        {
            next_difficulty_asert(
                asert_anchor,
                last_h,
                last_ts,
                TARGET_BLOCK_TIME_SECS,
                ASERT_HALFLIFE_SECS,
            )
            .max(share_diff)
        } else {
            block_diff.max(share_diff)
        };

        let (init_tpl, init_hdr_hash, init_blk_target) =
            local_work.build_template(init_height, init_prev_bid, now, init_block_diff);
        let (eff_sdiff, eff_starget) =
            effective_share_target(share_diff, init_block_diff, init_blk_target);
        let j1 = Job {
            job_id: format!("{:08x}", init_job_seq),
            height: init_height,
            header_template: init_tpl,
            header_hash: init_hdr_hash,
            share_target: eff_starget,
            block_target: init_blk_target,
            share_diff: eff_sdiff,
            block_diff: init_block_diff,
            rpc_template: None,
        };
        (
            None,
            None,
            init_height,
            init_prev_bid,
            asert_anchor,
            j1,
            None,
        )
    };

    let init_epoch = profile.epoch_from_height(init_height);
    println!(
        "[pool] building Epoch {} dataset for TensorHash v1.2 {} ({} MiB DAG, {} MiB LC, K_MIX={})...",
        init_epoch,
        profile.name,
        (profile.epoch_matrices as usize * profile.matrix_elems()) / (1024 * 1024),
        (profile.light_cache_rows as usize * profile.d) / (1024 * 1024),
        profile.k_mix
    );
    let t0 = Instant::now();
    let ds = Arc::new(EpochDataset::generate(profile, init_epoch));
    println!(
        "[pool] Epoch {} ready in {:.1} ms (seed={}..)",
        init_epoch,
        t0.elapsed().as_secs_f64() * 1000.0,
        &to_hex(ds.epoch_seed())[..16]
    );

    let init_block_diff_display = job1.block_diff;
    let init_share_diff_display = job1.share_diff;
    let mut recent = HashMap::new();
    recent.insert(job1.job_id.clone(), job1.clone());

    let mut dedup = BoundedDedupCache::new(DEFAULT_MAX_DEDUP_ENTRIES);
    for (jid, nonce) in recovered.seen_pairs {
        dedup.insert(jid, nonce);
    }

    let (kick_tx_opt, kick_rx_opt) = match poll_pair_opt {
        Some((tx, rx)) => (Some(tx), Some(rx)),
        None => (None, None),
    };

    let recovered_work = recovered
        .worker_share_work
        .values()
        .copied()
        .sum::<u128>()
        .min(u64::MAX as u128) as u64;

    let (rpc_submit_tx, rpc_submit_rx) = if rpc_client_opt.is_some() {
        let (tx, rx) = mpsc::sync_channel(BLOCK_SUBMIT_QUEUE_CAPACITY);
        (Some(tx), Some(rx))
    } else {
        (None, None)
    };
    let ctx = Arc::new(PoolContext {
        params: profile,
        config: PoolConfig {
            max_connections,
            max_conns_per_ip,
            max_submits_per_sec,
            require_testnet_p2pkh,
            read_timeout: Duration::from_secs(read_timeout_sec),
            auth_token,
            enforce_prefix,
            journal_path,
        },
        share_diff,
        local_work,
        rpc_client: rpc_client_opt.clone(),
        rpc_submit_tx,
        rpc_poll_kick: kick_tx_opt,
        rpc_refresh: Mutex::new(()),
        rpc_submissions: RpcBlockSubmissions::default(),
        chain: RwLock::new(ChainState {
            height: init_height,
            prev_block_id: init_prev_bid,
            asert_anchor,
            current_job: job1,
            recent_jobs: recent,
            seen_shares: dedup,
            epoch_dataset: Some(ds),
            blocks_found: recovered.blocks_found,
            total_minted_atomic: recovered.total_minted_atomic,
            total_dev_atomic: recovered.total_dev_atomic,
            worker_shares: recovered.worker_shares,
            worker_share_work: recovered.worker_share_work,
            last_rpc_fingerprint: init_rpc_fp,
            submitted_rpc_blocks: Vec::new(),
        }),
        ledger: Mutex::new(ledger_opt),
        verify_gate: VerifyGate::new(max_verify_inflight),
        stats: PoolStats {
            accepted_shares: AtomicU64::new(recovered.accepted_shares),
            accepted_work: AtomicU64::new(recovered_work),
            rejected_shares: AtomicU64::new(0),
            stale_shares: AtomicU64::new(0),
            duplicate_shares: AtomicU64::new(0),
            busy_rejections: AtomicU64::new(0),
            rate_limited_submits: AtomicU64::new(0),
            blocks_found: AtomicU64::new(recovered.blocks_found),
            blocks_submitted: AtomicU64::new(0),
            blocks_submit_ok: AtomicU64::new(0),
            blocks_mainchain: AtomicU64::new(0),
            blocks_orphaned: AtomicU64::new(0),
            blocks_rejected: AtomicU64::new(0),
            node_tip_height: AtomicU64::new(init_height.saturating_sub(1)),
            active_connections: AtomicU64::new(0),
            rejected_connections: AtomicU64::new(0),
            total_verify_us: AtomicU64::new(0),
            verify_count: AtomicU64::new(0),
            started_at: Instant::now(),
        },
        next_conn_id: AtomicU64::new(0),
        next_prefix: AtomicU64::new(1),
        next_job_seq: AtomicU64::new(init_job_seq),
        subscribers: Mutex::new(HashMap::new()),
        connected_ips: Mutex::new(HashMap::new()),
    });

    if let (Some(rpc), Some(poll_rx), Some(submit_rx)) =
        (rpc_client_opt, kick_rx_opt, rpc_submit_rx)
    {
        let submit_ctx = Arc::clone(&ctx);
        let submit_rpc = Arc::clone(&rpc);
        thread::Builder::new()
            .name("block-rpc-submit".into())
            .spawn(move || run_rpc_submitter(submit_ctx, submit_rpc, submit_rx))
            .expect("failed to spawn block RPC submit worker");
        let poll_ctx = Arc::clone(&ctx);
        thread::spawn(move || {
            run_rpc_poller(poll_ctx, rpc, poll_rx, Duration::from_millis(poll_ms))
        });
    }

    let http_ctx = Arc::clone(&ctx);
    let http_addr = http_bind.clone();
    thread::spawn(move || run_http_stats(http_ctx, http_addr));

    let listener = TcpListener::bind(&bind).expect("failed to bind Stratum TCP listener");
    println!(
        "[pool] TensorCash Hardened Stratum v1 ({}, ASERT T={}s tau={}s) listening on {} | height={} | max_conn={} | max_verify={} | share_diff={} | block_diff={}",
        ctx.mode_name(),
        TARGET_BLOCK_TIME_SECS,
        ASERT_HALFLIFE_SECS,
        bind,
        init_height,
        max_connections,
        max_verify_inflight,
        init_share_diff_display,
        init_block_diff_display
    );

    for stream in listener.incoming().flatten() {
        let accepted = Instant::now();
        let Ok(peer) = stream.peer_addr() else {
            continue;
        };
        let ip = match peer.ip() {
            IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4),
            ip => ip,
        };
        let Some(slot) = ConnectionSlot::acquire(&ctx, ip) else {
            continue;
        };
        if let Err(e) =
            thread::Builder::new().spawn(move || handle_client(slot, stream, peer, accepted))
        {
            eprintln!("[pool] could not spawn client handler: {e}");
        }
    }
}

#[cfg(test)]
mod rpc_submission_tests {
    use super::*;

    #[test]
    fn submit_timeout_allows_the_next_sibling_after_cooldown() {
        let submissions = RpcBlockSubmissions::default();
        let parent = (22_137, [42; 32]);
        let (tx, rx) = mpsc::sync_channel(BLOCK_SUBMIT_QUEUE_CAPACITY);
        let start = Instant::now();
        assert_eq!(submissions.try_enqueue(parent, start, &tx, 1), Ok(()));
        assert_eq!(rx.try_recv(), Ok(1));
        assert_eq!(
            submissions.try_enqueue(parent, start, &tx, 2),
            Err(QueueBlockError::Parent(RpcParentState::InFlight))
        );

        let timed_out_at = start + Duration::from_secs(120);
        let timeout = Err("RPC read failed: Resource temporarily unavailable (os error 11)".into());
        submissions.complete(parent, timed_out_at, &timeout);
        let retry_at = timed_out_at + SUBMIT_RETRY_COOLDOWN;
        assert_eq!(
            submissions.try_enqueue(parent, retry_at - Duration::from_millis(1), &tx, 2),
            Err(QueueBlockError::Parent(RpcParentState::RetryAfter(
                retry_at
            )))
        );
        assert_eq!(submissions.try_enqueue(parent, retry_at, &tx, 2), Ok(()));
        assert_eq!(rx.try_recv(), Ok(2));
        submissions.complete(parent, retry_at, &Ok(SubmitOutcome::Accepted));
        assert_eq!(
            submissions.try_enqueue(parent, retry_at + SUBMIT_RETRY_COOLDOWN, &tx, 3),
            Err(QueueBlockError::Parent(RpcParentState::Accepted))
        );
    }

    #[test]
    fn only_definitive_duplicate_suppresses_siblings() {
        let submissions = RpcBlockSubmissions::default();
        let parent = (1, [1; 32]);
        let (tx, rx) = mpsc::sync_channel(BLOCK_SUBMIT_QUEUE_CAPACITY);
        let start = Instant::now();
        assert_eq!(submissions.try_enqueue(parent, start, &tx, 1), Ok(()));
        assert_eq!(rx.try_recv(), Ok(1));
        submissions.complete(parent, start, &Ok(SubmitOutcome::DuplicateInconclusive));
        let after = start + SUBMIT_RETRY_COOLDOWN;
        assert_eq!(submissions.try_enqueue(parent, after, &tx, 2), Ok(()));
        assert_eq!(rx.try_recv(), Ok(2));
        submissions.complete(parent, after, &Ok(SubmitOutcome::Duplicate));
        assert_eq!(
            submissions.try_enqueue(parent, after, &tx, 3),
            Err(QueueBlockError::Parent(RpcParentState::Accepted))
        );
    }

    #[test]
    fn full_queue_does_not_reserve_parent() {
        let submissions = RpcBlockSubmissions::default();
        let first = (1, [1; 32]);
        let second = (2, [2; 32]);
        let (tx, rx) = mpsc::sync_channel(BLOCK_SUBMIT_QUEUE_CAPACITY);
        let now = Instant::now();
        assert_eq!(submissions.try_enqueue(first, now, &tx, 1), Ok(()));
        assert_eq!(
            submissions.try_enqueue(second, now, &tx, 2),
            Err(QueueBlockError::Full)
        );
        assert_eq!(rx.try_recv(), Ok(1));
        assert_eq!(submissions.try_enqueue(second, now, &tx, 2), Ok(()));
        assert_eq!(rx.try_recv(), Ok(2));
        submissions.cancel(second);
        assert_eq!(submissions.try_enqueue(second, now, &tx, 3), Ok(()));
    }
}

#[cfg(test)]
mod epoch_tests {
    use super::*;

    #[test]
    fn rollover_drains_old_references_before_rebuild() {
        let gate = VerifyGate::new(1);
        let mut slot = Some(Arc::new(EpochDataset::generate(Params::TINY, 0)));
        let old = Arc::downgrade(slot.as_ref().unwrap());
        let permit = gate.try_acquire(Duration::ZERO).unwrap();
        let in_flight = Arc::clone(slot.as_ref().unwrap());
        assert_eq!(evict_epoch_dataset(&mut slot, 0), None);
        assert_eq!(evict_epoch_dataset(&mut slot, 1), Some(0));
        assert!(slot.is_none());
        assert_eq!(old.strong_count(), 1);
        thread::scope(|scope| {
            let rebuild = scope.spawn(|| {
                let _pause = gate.pause_and_drain();
                assert!(
                    old.upgrade().is_none(),
                    "old dataset survived into replacement allocation"
                );
                assert!(gate.try_acquire(Duration::ZERO).is_none());
                Arc::new(EpochDataset::generate(Params::TINY, 1))
            });
            let state = gate.state.lock().unwrap();
            let (state, _) = gate
                .cvar
                .wait_timeout_while(state, Duration::from_secs(5), |s| !s.paused)
                .unwrap();
            let paused = state.paused;
            drop(state);
            let rejects_while_draining = gate.try_acquire(Duration::ZERO).is_none();
            drop(in_flight);
            drop(permit);
            slot = Some(rebuild.join().unwrap());
            assert!(paused && rejects_while_draining);
        });
        assert_eq!(slot.as_ref().unwrap().epoch(), 1);
        assert!(gate.try_acquire(Duration::ZERO).is_some());
    }
}
