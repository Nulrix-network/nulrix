//! Public chain summaries and an authenticated, separately rate-limited seed heartbeat.
use super::*;
use axum::{body::Bytes, extract::DefaultBodyLimit};
use hmac::{Hmac, KeyInit, Mac};
use ironwood::ChainRpc;
use num_bigint::BigUint;
use sha2::Sha256;
use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex as AsyncMutex;

mod search;
pub const HEARTBEAT_PATH: &str = "/v1/internal/heartbeat";
const EPOCH: u64 = 16_384;
const SPACING: f64 = 15.0;
const TTL: Duration = Duration::from_secs(5);
const BLOCK_CAP: usize = 512;
const MAX_CHART: usize = 200;
const MAX_TXIDS: usize = 50;
#[cfg(test)]
const ZERO: &str = "0000000000000000000000000000000000000000000000000000000000000000";

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            HEARTBEAT_PATH,
            post(heartbeat).layer(DefaultBodyLimit::max(1024)),
        )
        .route("/v1/network/overview", get(overview))
        .route("/v1/blocks/recent", get(recent))
        .route("/v1/search/{q}", get(search::search))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DashError {
    NotFound,
    Upstream(&'static str),
}
impl IntoResponse for DashError {
    fn into_response(self) -> Response {
        match self {
            Self::NotFound => error(StatusCode::NOT_FOUND, "not found"),
            Self::Upstream(m) => error(StatusCode::BAD_GATEWAY, m),
        }
    }
}
fn hash(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|s| is_hash(s))
        .map(str::to_ascii_lowercase)
}
fn is_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn now_utc() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn valid_node_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub fn valid_label(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.trim() == s && !s.chars().any(char::is_control)
}
pub fn read_key(path: &str) -> Result<[u8; 32], &'static str> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path)
        .map_err(|_| "open failed")?
        .take(129)
        .read_to_string(&mut text)
        .map_err(|_| "read failed")?;
    if text.len() > 128 || !is_hash(text.trim()) {
        return Err("expected 32-byte hex key");
    }
    let mut out = [0; 32];
    hex::decode_to_slice(text.trim(), &mut out).map_err(|_| "invalid hex")?;
    Ok(out)
}

/// Compact nBits decoding, rejecting zero, sign, overflow, and noncanonical encodings.
/// Returns None if the resulting chain-work value cannot fit the API's u128 bound.
fn compact_bits_to_diff(s: &str) -> Option<u128> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let bits = u32::from_str_radix(s, 16).ok()?;
    let exp = (bits >> 24) as usize;
    let mantissa = bits & 0x007fffff;
    if bits & 0x00800000 != 0 || mantissa == 0 || exp == 0 || exp > 33 {
        return None;
    }
    let target = if exp <= 3 {
        BigUint::from(mantissa >> (8 * (3 - exp)))
    } else {
        BigUint::from(mantissa) << (8 * (exp - 3))
    };
    if target.bits() == 0 || target.bits() > 256 {
        return None;
    }
    let bytes = target.to_bytes_be();
    let mut size = bytes.len();
    let mut compact = bytes
        .iter()
        .take(3)
        .fold(0u32, |n, b| (n << 8) | u32::from(*b))
        << (8 * 3usize.saturating_sub(size));
    if compact & 0x00800000 != 0 {
        compact >>= 8;
        size += 1;
    }
    if bits != ((size as u32) << 24) | compact {
        return None;
    }
    ((BigUint::from(1u8) << 256usize) / (target + 1u8))
        .try_into()
        .ok()
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Heartbeat {
    node_id: String,
    region: String,
    height: u64,
    best_hash: String,
    connections: u32,
    ts_utc: u64,
}
#[derive(PartialEq, Eq, Debug)]
enum AuthError {
    Signature,
    Body,
    Timestamp,
}
fn authenticate(
    key: &[u8; 32],
    signature: &str,
    body: &[u8],
    now: u64,
) -> Result<Heartbeat, AuthError> {
    if signature.len() != 64
        || !signature
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(AuthError::Signature);
    }
    let mut sig = [0; 32];
    hex::decode_to_slice(signature, &mut sig).map_err(|_| AuthError::Signature)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| AuthError::Signature)?;
    mac.update(body);
    mac.verify_slice(&sig).map_err(|_| AuthError::Signature)?;
    let mut hb: Heartbeat = serde_json::from_slice(body).map_err(|_| AuthError::Body)?;
    if !valid_node_id(&hb.node_id)
        || !valid_label(&hb.region, 64)
        || !is_hash(&hb.best_hash)
        || hb.height > u32::MAX.into()
    {
        return Err(AuthError::Body);
    }
    if now.abs_diff(hb.ts_utc) > 60 {
        return Err(AuthError::Timestamp);
    }
    hb.best_hash.make_ascii_lowercase();
    Ok(hb)
}
#[derive(Clone)]
struct Record {
    hb: Heartbeat,
    received: Instant,
}
async fn heartbeat(State(a): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let d = &a.dashboard;
    let Some(key) = &d.heartbeat_key else {
        return DashError::NotFound.into_response();
    };
    let mut signatures = headers.get_all("x-tc-signature").iter();
    let sig = signatures
        .next()
        .and_then(|x| x.to_str().ok())
        .filter(|_| signatures.next().is_none())
        .unwrap_or("");
    let hb = match authenticate(key, sig, &body, now_utc()) {
        Ok(hb) if hb.node_id != d.node_id => hb,
        Err(AuthError::Signature | AuthError::Timestamp) => {
            return error(StatusCode::UNAUTHORIZED, "invalid heartbeat authentication");
        }
        _ => return error(StatusCode::BAD_REQUEST, "invalid heartbeat"),
    };
    let mut peers = d.peers.lock().unwrap();
    if let Some(record) = peers.get(&hb.node_id) {
        // A signed duplicate never extends liveness; an older packet cannot roll state back.
        if hb.ts_utc == record.hb.ts_utc
            && hb.best_hash == record.hb.best_hash
            && hb.height == record.hb.height
        {
            return Json(json!({"ok":true})).into_response();
        }
        if hb.ts_utc <= record.hb.ts_utc {
            return error(StatusCode::CONFLICT, "out-of-order heartbeat");
        }
    } else if peers.len() >= 16 {
        peers.retain(|_, r| r.received.elapsed() <= Duration::from_secs(90));
        if peers.len() >= 16 {
            return error(StatusCode::SERVICE_UNAVAILABLE, "seed capacity reached");
        }
    }
    peers.insert(
        hb.node_id.clone(),
        Record {
            hb,
            received: Instant::now(),
        },
    );
    Json(json!({"ok":true})).into_response()
}

fn seed_status(age: u64, local: u64, remote: u64, common_matches: Option<bool>) -> &'static str {
    if age > 90 {
        return "offline";
    }
    if remote > local {
        return if remote - local <= 2 {
            "synced"
        } else {
            "lagging"
        };
    }
    match common_matches {
        Some(false) => "diverged",
        Some(true) if local - remote <= 2 => "synced",
        Some(true) => "lagging",
        None => "offline", // upstream could not verify the common height
    }
}

#[derive(Clone, Debug)]
struct Tip {
    height: u64,
    hash: String,
}
#[derive(Debug)]
struct Block {
    height: u64,
    hash: String,
    time: u64,
    previous_hash: Option<String>,
    txids: Vec<String>,
    tx_count: usize,
    size_bytes: u64,
    bits: String,
    asert_difficulty: u128,
    tree_size: u64,
    version: i64,
    merkle_root: String,
    nonce: String,
}
impl Block {
    fn parse(v: &Value, expected_hash: &str) -> Option<Self> {
        let hash_str = hash(&v["hash"]).filter(|s| s == expected_hash)?;
        let height = v["height"].as_u64().filter(|h| u32::try_from(*h).is_ok())?;
        let previous_hash = if height == 0 {
            None
        } else {
            Some(hash(&v["previousblockhash"])?)
        };
        let tx = v["tx"].as_array()?;
        let txids = tx
            .iter()
            .take(MAX_TXIDS)
            .map(hash)
            .collect::<Option<Vec<_>>>()?;
        let bits = v["bits"].as_str()?.to_ascii_lowercase();
        let size = &v["trees"]["ironwood"]["size"];
        Some(Self {
            height,
            hash: hash_str,
            time: v["time"].as_u64()?,
            previous_hash,
            txids,
            tx_count: tx.len(),
            size_bytes: v["size"].as_u64()?,
            asert_difficulty: compact_bits_to_diff(&bits)?,
            bits,
            tree_size: if size.is_null() { 0 } else { size.as_u64()? },
            version: v["version"].as_i64()?,
            merkle_root: hash(&v["merkleroot"])?,
            nonce: hash(&v["nonce"])?,
        })
    }
}
#[derive(Default)]
struct BlockCache {
    by_hash: HashMap<String, Arc<Block>>,
    insertion: VecDeque<String>,
}
impl BlockCache {
    fn insert(&mut self, b: Arc<Block>) {
        if self.by_hash.contains_key(&b.hash) {
            return;
        }
        if self.by_hash.len() == BLOCK_CAP
            && let Some(old) = self.insertion.pop_front()
        {
            self.by_hash.remove(&old);
        }
        self.insertion.push_back(b.hash.clone());
        self.by_hash.insert(b.hash.clone(), b);
    }
}
type Cached<T> = Option<(Instant, Result<T, DashError>)>;
type Window = Vec<Arc<Block>>;
struct ChainWindow {
    tip_hash: String,
    blocks: Window,
}
pub struct Dashboard {
    node_id: String,
    region: String,
    stage_label: String,
    pub heartbeat_key: Option<[u8; 32]>,
    pub heartbeat_hits: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    peers: Mutex<HashMap<String, Record>>,
    tip_cache: AsyncMutex<Cached<Tip>>,
    overview_cache: AsyncMutex<Cached<Arc<Value>>>,
    blocks: AsyncMutex<BlockCache>,
    window: AsyncMutex<Option<ChainWindow>>,
    genesis: tokio::sync::OnceCell<String>,
}
impl Dashboard {
    pub fn new(
        node_id: String,
        region: String,
        stage_label: String,
        heartbeat_key: Option<[u8; 32]>,
    ) -> Self {
        Self {
            node_id,
            region,
            stage_label,
            heartbeat_key,
            heartbeat_hits: Mutex::default(),
            peers: Mutex::default(),
            tip_cache: AsyncMutex::default(),
            overview_cache: AsyncMutex::default(),
            blocks: AsyncMutex::default(),
            window: AsyncMutex::default(),
            genesis: tokio::sync::OnceCell::new(),
        }
    }
    async fn tip<R: ChainRpc>(&self, rpc: &R) -> Result<Tip, DashError> {
        let mut memo = self.tip_cache.lock().await;
        if let Some((_, data)) = memo.as_ref().filter(|(at, _)| at.elapsed() < TTL) {
            return data.clone();
        }
        let result = async {
            let v = rpc
                .call("getblockchaininfo", json!([]))
                .await
                .map_err(|_| DashError::Upstream("cannot read chain tip"))?;
            Ok(Tip {
                height: v["blocks"]
                    .as_u64()
                    .ok_or(DashError::Upstream("invalid chain tip"))?,
                hash: hash(&v["bestblockhash"])
                    .ok_or(DashError::Upstream("invalid chain tip hash"))?,
            })
        }
        .await;
        *memo = Some((Instant::now(), result.clone()));
        result
    }
    async fn block(&self, a: &App, h: &str) -> Result<Arc<Block>, DashError> {
        self.cached_block(h, async {
            a.rpc_detail("getblock", json!([h, 1])).await.map_err(|e| {
                if e.not_found() {
                    DashError::NotFound
                } else {
                    DashError::Upstream("cannot read block")
                }
            })
        })
        .await
    }
    async fn cached_block(
        &self,
        h: &str,
        load: impl Future<Output = Result<Value, DashError>>,
    ) -> Result<Arc<Block>, DashError> {
        let mut cache = self.blocks.lock().await;
        if let Some(b) = cache.by_hash.get(h) {
            return Ok(b.clone());
        }
        let block = Arc::new(
            Block::parse(&load.await?, h).ok_or(DashError::Upstream("invalid block metadata"))?,
        );
        cache.insert(block.clone());
        Ok(block)
    }
    async fn block_row(&self, a: &App, b: &Block) -> Result<Value, DashError> {
        let parent = match b.previous_hash.as_deref() {
            Some(h) => Some(self.block(a, h).await?),
            None => None,
        };
        block_row(b, parent.as_deref())
    }
    async fn window(&self, a: &App, tip: &Tip, want: usize) -> Result<Window, DashError> {
        let mut window = self.window.lock().await;
        let available = usize::try_from(tip.height.saturating_add(1)).unwrap_or(usize::MAX);
        let requested = want.min(available);
        let desired = want
            .max(window.as_ref().map_or(0, |w| w.blocks.len()))
            .min(available);
        if let Some(previous) = window
            .as_ref()
            .filter(|w| w.tip_hash == tip.hash && w.blocks.len() >= desired)
        {
            return Ok(previous.blocks[..desired].to_vec());
        }
        let old = window.as_ref().map(|x| &x.blocks);
        let (mut out, mut next) = (Vec::with_capacity(desired), tip.hash.clone());
        while out.len() < desired {
            if let Some(tail) =
                old.and_then(|v| v.iter().position(|b| b.hash == next).map(|i| &v[i..]))
            {
                let suffix = &tail[..tail.len().min(desired - out.len())];
                out.extend_from_slice(suffix);
                if out.len() == desired {
                    break;
                }
                next = suffix
                    .last()
                    .and_then(|b| b.previous_hash.clone())
                    .ok_or(DashError::Upstream("truncated block history"))?;
            }
            if out.len() == desired {
                break;
            }
            let block = self.block(a, &next).await?;
            if block.height != tip.height - out.len() as u64 {
                return Err(DashError::Upstream("inconsistent block history"));
            }
            next = block.previous_hash.clone().unwrap_or_default();
            out.push(block);
        }
        *window = Some(ChainWindow {
            tip_hash: tip.hash.clone(),
            blocks: out.clone(),
        });
        out.truncate(requested);
        Ok(out)
    }
}
fn block_row(b: &Block, parent: Option<&Block>) -> Result<Value, DashError> {
    let previous_size = parent.map_or(0, |p| p.tree_size);
    let spacing = parent.map(|p| i128::from(b.time) - i128::from(p.time));
    let actions = b
        .tree_size
        .checked_sub(previous_size)
        .ok_or(DashError::Upstream("inconsistent Ironwood tree size"))?;
    Ok(
        json!({"height":b.height,"hash":b.hash,"time":b.time,"spacing_secs":spacing,
        "tx_count":b.tx_count,"ironwood_actions":actions,"size_bytes":b.size_bytes,"bits":b.bits,"asert_difficulty":b.asert_difficulty}),
    )
}
async fn hash_at(a: &App, height: u64) -> Result<String, DashError> {
    let v = a
        .rpc_call("getblockhash", json!([height]))
        .await
        .map_err(|_| DashError::Upstream("cannot verify chain height"))?;
    hash(&v).ok_or(DashError::Upstream("invalid block hash"))
}
async fn overview_inner(a: &App) -> Result<Value, DashError> {
    let d = &a.dashboard;
    let tip = d.tip(a).await?;
    let (blocks, info, state, genesis) = tokio::join!(
        d.window(a, &tip, 61),
        a.rpc_call("getinfo", json!([])),
        a.rpc_call("z_gettreestate", json!([tip.hash])),
        d.genesis.get_or_try_init(|| hash_at(a, 0))
    );
    let blocks = blocks?;
    let info = info.map_err(|_| DashError::Upstream("cannot read node info"))?;
    let state = state.map_err(|_| DashError::Upstream("cannot read Ironwood treestate"))?;
    if hash(&state["hash"]).as_deref() != Some(&tip.hash)
        || state["height"].as_u64() != Some(tip.height)
    {
        return Err(DashError::Upstream("inconsistent Ironwood treestate"));
    }
    let first = &blocks[0];
    let samples = blocks.len() - 1;
    let avg =
        (samples > 0).then(|| (first.time as f64 - blocks[samples].time as f64) / samples as f64);
    let mut seeds = vec![
        json!({"node_id":d.node_id,"region":d.region,"height":tip.height,"best_hash":tip.hash,
        "connections":info["connections"].as_u64().ok_or(DashError::Upstream("invalid peer count"))?,
        "last_seen_sec":0,"status":"synced"}),
    ];
    let mut remote: Vec<_> = d.peers.lock().unwrap().values().cloned().collect();
    remote.sort_unstable_by(|a, b| a.hb.node_id.cmp(&b.hb.node_id));
    let mut common = HashMap::new();
    for Record { hb, received } in remote {
        let age = received.elapsed().as_secs();
        let matched = if age > 90 || hb.height > tip.height {
            None
        } else {
            if !common.contains_key(&hb.height) {
                common.insert(hb.height, hash_at(a, hb.height).await.ok());
            }
            common[&hb.height].as_ref().map(|h| h == &hb.best_hash)
        };
        let status = seed_status(age, tip.height, hb.height, matched);
        seeds.push(json!({"node_id":hb.node_id,"region":hb.region,"height":hb.height,"best_hash":hb.best_hash,
            "connections":hb.connections,"last_seen_sec":age,"status":status}));
    }
    let root = if state["ironwood"].is_null() && first.tree_size == 0 {
        None
    } else {
        Some(
            hash(&state["ironwood"]["commitments"]["finalRoot"])
                .ok_or(DashError::Upstream("invalid Ironwood root"))?,
        )
    };
    Ok(
        json!({"network":a.network,"stage_label":d.stage_label,"magic_hex":(a.network == "testnet0").then_some("544e4302"),
        "genesis_hash":genesis?,"height":tip.height,"best_block_hash":tip.hash,"tip_time":first.time,
        "epoch":tip.height/EPOCH,"epoch_blocks":EPOCH,"epoch_block_offset":tip.height%EPOCH,
        "blocks_to_next_epoch":EPOCH-tip.height%EPOCH,"target_spacing_secs":SPACING,"avg_block_time_60":avg,
        "bits":first.bits,"asert_difficulty":first.asert_difficulty,"est_nonces_per_s":first.asert_difficulty as f64/SPACING,
        "ironwood_tree_size":first.tree_size,"ironwood_root_hex":root,"seeds":seeds,"cached_at_utc":now_utc()}),
    )
}
async fn overview(State(a): State<App>) -> Result<Json<Arc<Value>>, DashError> {
    let mut guard = a.dashboard.overview_cache.lock().await;
    if let Some((_, cached)) = guard.as_ref().filter(|(at, _)| at.elapsed() < TTL) {
        return cached.clone().map(Json);
    }
    let result = overview_inner(&a).await.map(Arc::new);
    *guard = Some((Instant::now(), result.clone()));
    result.map(Json)
}
#[derive(Deserialize)]
struct RecentQuery {
    limit: Option<usize>,
    chart: Option<usize>,
}
async fn recent(State(a): State<App>, Query(q): Query<RecentQuery>) -> Response {
    let (limit, chart) = (q.limit.unwrap_or(20), q.chart.unwrap_or(120));
    if !(1..=50).contains(&limit) || !(1..=MAX_CHART).contains(&chart) {
        return error(
            StatusCode::BAD_REQUEST,
            "limit must be 1..50; chart must be 1..200",
        );
    }
    async fn result(a: &App, limit: usize, chart: usize) -> Result<Json<Value>, DashError> {
        let tip = a.dashboard.tip(a).await?;
        let w = a.dashboard.window(a, &tip, limit.max(chart) + 1).await?;
        let rows = w
            .iter()
            .take(limit.max(chart))
            .enumerate()
            .map(|(i, b)| block_row(b, w.get(i + 1).map(Arc::as_ref)))
            .collect::<Result<Vec<_>, _>>()?;
        let chart: Vec<_> = rows
            .iter()
            .take(chart)
            .rev()
            .map(|r| {
                json!({"height":r["height"],"time":r["time"],
            "spacing_secs":r["spacing_secs"],"asert_difficulty":r["asert_difficulty"]})
            })
            .collect();
        Ok(Json(
            json!({"height":tip.height,"best_block_hash":tip.hash,"blocks":&rows[..rows.len().min(limit)],"chart":chart}),
        ))
    }
    result(&a, limit, chart).await.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn canonical_compact_vectors() {
        assert_eq!(compact_bits_to_diff("200f0f0f"), Some(17));
        assert_eq!(compact_bits_to_diff("1e00ffff"), Some(16_777_472));
        for invalid in [
            "00000000", "1e80ffff", "2200ffff", "1f0000ff", "1e00fzff", "1e00ff", "01010000",
        ] {
            assert_eq!(compact_bits_to_diff(invalid), None, "{invalid}");
        }
    }
    #[test]
    fn heartbeat_checks_raw_bytes_timestamp_and_identity() {
        let key = [123; 32];
        let mut hb = json!({"node_id":"seed1-us","region":"US","height":100,"best_hash":"ab".repeat(32),"connections":4,"ts_utc":1000});
        let signed = |v: &Value| {
            let bytes = serde_json::to_vec(v).unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
            mac.update(&bytes);
            (hex::encode(mac.finalize().into_bytes()), bytes)
        };
        let (s, mut b) = signed(&hb);
        assert_eq!(authenticate(&key, &s, &b, 1060).unwrap().height, 100);
        assert_eq!(
            authenticate(&key, &s, &b, 1061).err(),
            Some(AuthError::Timestamp)
        );
        assert_eq!(
            authenticate(&key, &s, &b, 939).err(),
            Some(AuthError::Timestamp)
        );
        assert_eq!(
            authenticate(&[1; 32], &s, &b, 1000).err(),
            Some(AuthError::Signature)
        );
        b.push(b' ');
        assert_eq!(
            authenticate(&key, &s, &b, 1000).err(),
            Some(AuthError::Signature)
        );
        hb["node_id"] = json!("seed1/us");
        let (s, b) = signed(&hb);
        assert_eq!(
            authenticate(&key, &s, &b, 1000).err(),
            Some(AuthError::Body)
        );
    }
    #[test]
    fn seed_status_on_common_height_and_age() {
        for (age, local, remote, matched, status) in [
            (90, 100, 99, Some(true), "synced"),
            (0, 100, 102, None, "synced"),
            (1, 100, 80, Some(true), "lagging"),
            (1, 100, 103, None, "lagging"),
            (1, 100, 99, Some(false), "diverged"),
            (91, 100, 100, Some(true), "offline"),
            (1, 100, 99, None, "offline"),
        ] {
            assert_eq!(seed_status(age, local, remote, matched), status);
        }
    }
    fn fixture(h: usize) -> Value {
        json!({"height":h,"hash":format!("{h:064x}"),"previousblockhash":format!("{:064x}",h.saturating_sub(1)),"time":h*15,
            "tx":[ZERO],"size":286,"bits":"1e00ffff","trees":{"ironwood":{"size":h}},"version":1,"merkleroot":ZERO,"nonce":ZERO})
    }
    fn test_dashboard() -> Dashboard {
        Dashboard::new("seed2-eu".into(), "EU".into(), "test".into(), None)
    }
    #[tokio::test]
    async fn concurrent_block_load_coalesces_and_cache_is_bounded() {
        let d = Arc::new(test_dashboard());
        let loads = Arc::new(AtomicUsize::new(0));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..100 {
            let (d, loads) = (d.clone(), loads.clone());
            tasks.spawn(async move {
                d.cached_block(&format!("{:064x}", 1), async {
                    loads.fetch_add(1, Ordering::Relaxed);
                    tokio::task::yield_now().await;
                    Ok(fixture(1))
                })
                .await
                .unwrap()
            });
        }
        while let Some(r) = tasks.join_next().await {
            assert_eq!(r.unwrap().height, 1);
        }
        assert_eq!(loads.load(Ordering::Relaxed), 1);
        for h in 2..=BLOCK_CAP + 2 {
            d.cached_block(&format!("{h:064x}"), async { Ok(fixture(h)) })
                .await
                .unwrap();
        }
        let cache = d.blocks.lock().await;
        assert_eq!(cache.by_hash.len(), BLOCK_CAP);
        assert!(!cache.by_hash.contains_key(&format!("{:064x}", 1)));
        let (b, p) = (
            cache.by_hash[&format!("{:064x}", 3)].as_ref(),
            Block::parse(&fixture(2), &format!("{:064x}", 2)).unwrap(),
        );
        let row = block_row(b, Some(&p)).unwrap();
        assert_eq!(row["ironwood_actions"], 1);
        assert_eq!(row["spacing_secs"], 15);
    }
}
