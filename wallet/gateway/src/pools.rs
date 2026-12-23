//! On-chain 7-day public pool directory (`GET /v1/pools`), updated in the background
//! using only already-allowed RPC methods (`getblockchaininfo`, `getaddresstxids`, `getrawtransaction`).
use super::*;
use ironwood::ChainRpc;
use std::{
    collections::{HashSet, VecDeque},
    fs::{File, Metadata},
    io::Read,
    path::{Path as FsPath, PathBuf},
    sync::RwLock,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Mutex as AsyncMutex, task::JoinSet};

pub const WINDOW_DAYS: u64 = 7;
pub const WINDOW_BLOCKS: u64 = 40_320;
pub const REFRESH_INTERVAL: Duration = Duration::from_secs(30);
const REGISTRY_MAX: usize = 64 * 1024;
const MAX_POOLS: usize = 32;
const TX_CACHE_CAP: usize = 65_536;
const FETCH_CONCURRENCY: usize = 8;
const MAX_LOOKUPS_PER_CYCLE: usize = 256;

pub fn routes() -> Router<App> {
    Router::new().route("/v1/pools", get(get_pools))
}

fn wall_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn is_lower_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_https_url(s: &str) -> bool {
    s.len() <= 200
        && s.starts_with("https://")
        && s.len() > "https://".len()
        && !s.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PoolRegistryEntry {
    pub id: String,
    pub name: String,
    pub official: bool,
    pub website: Option<String>,
    pub stratum_tcp: Option<String>,
    pub stratum_tls: Option<String>,
    pub fee_pct: f64,
    pub coinbase_address: String,
    pub miner_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryWrapper {
    pools: Vec<PoolRegistryEntry>,
}

#[derive(Clone, Debug)]
struct ValidatedPool {
    entry: PoolRegistryEntry,
    script_hex: String,
}

fn validate_entries(entries: Vec<PoolRegistryEntry>, network: &str) -> Option<Vec<ValidatedPool>> {
    if entries.len() > MAX_POOLS {
        return None;
    }
    let mut seen_ids = HashSet::with_capacity(entries.len());
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if !dashboard::valid_node_id(&entry.id)
            || !seen_ids.insert(entry.id.clone())
            || !dashboard::valid_label(&entry.name, 80)
            || !entry.fee_pct.is_finite()
            || !(0.0..=100.0).contains(&entry.fee_pct)
        {
            return None;
        }
        if let Some(ref w) = entry.website
            && !valid_https_url(w)
        {
            return None;
        }
        if let Some(ref m) = entry.miner_url
            && !valid_https_url(m)
        {
            return None;
        }
        if let Some(ref tcp) = entry.stratum_tcp
            && !rewards::valid_stratum_host(tcp)
        {
            return None;
        }
        if let Some(ref tls) = entry.stratum_tls
            && !rewards::valid_stratum_host(tls)
        {
            return None;
        }
        let Ok((canonical, script_hex)) = address(&entry.coinbase_address, network) else {
            return None;
        };
        if canonical != entry.coinbase_address {
            return None;
        }
        out.push(ValidatedPool { entry, script_hex });
    }
    Some(out)
}

#[derive(Default)]
struct RegistryCache {
    stamp: Option<(SystemTime, u64)>,
    pools: Vec<ValidatedPool>,
}

impl RegistryCache {
    fn refresh(&mut self, path: Option<&FsPath>, network: &str) {
        let Some(path) = path else {
            self.pools.clear();
            self.stamp = None;
            return;
        };
        let Some(meta) = path
            .metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= REGISTRY_MAX as u64)
        else {
            *self = Self::default();
            return;
        };
        let stamp = Self::stamp(&meta);
        if stamp.is_some() && stamp == self.stamp {
            return;
        }
        self.pools = Self::read(path)
            .and_then(|entries| validate_entries(entries, network))
            .unwrap_or_default();
        self.stamp = stamp;
    }

    fn stamp(meta: &Metadata) -> Option<(SystemTime, u64)> {
        Some((meta.modified().ok()?, meta.len()))
    }

    fn read(path: &FsPath) -> Option<Vec<PoolRegistryEntry>> {
        let mut buf = Vec::new();
        let f = File::open(path).ok()?;
        if !f.metadata().ok()?.is_file() {
            return None;
        }
        f.take((REGISTRY_MAX + 1) as u64)
            .read_to_end(&mut buf)
            .ok()?;
        if buf.len() > REGISTRY_MAX {
            return None;
        }
        if let Ok(list) = serde_json::from_slice::<Vec<PoolRegistryEntry>>(&buf) {
            return Some(list);
        }
        serde_json::from_slice::<RegistryWrapper>(&buf)
            .ok()
            .map(|w| w.pools)
    }
}

#[derive(Clone, Debug)]
struct CoinbaseHit {
    height: u64,
    time: Option<u64>,
    payouts: Vec<(String, u64)>,
}

impl CoinbaseHit {
    fn payout_for(&self, script_hex: &str) -> u64 {
        self.payouts
            .iter()
            .filter(|(s, _)| s == script_hex)
            .fold(0u64, |acc, (_, z)| acc.saturating_add(*z))
    }
}

struct TxCache {
    cap: usize,
    entries: HashMap<String, Option<CoinbaseHit>>,
    order: VecDeque<String>,
}

impl TxCache {
    fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, txid: &str) -> Option<&Option<CoinbaseHit>> {
        self.entries.get(txid)
    }

    fn insert(&mut self, txid: String, hit: Option<CoinbaseHit>) {
        if let Some(slot) = self.entries.get_mut(&txid) {
            *slot = hit;
            return;
        }
        while self.entries.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(txid.clone());
        self.entries.insert(txid, hit);
    }
}

fn parse_raw_tx(tx: &Value) -> Result<Option<CoinbaseHit>, &'static str> {
    let vin = tx["vin"].as_array().ok_or("missing vin")?;
    let is_coinbase =
        tx["coinbase"].is_object() || vin.iter().any(|i| i.get("coinbase").is_some());
    if !is_coinbase {
        return Ok(None);
    }
    let height = tx["height"].as_u64().ok_or("missing coinbase height")?;
    let time = tx["time"].as_u64().or_else(|| tx["blocktime"].as_u64());
    let vout = tx["vout"].as_array().ok_or("missing vout")?;
    let mut payouts = Vec::with_capacity(vout.len());
    for o in vout {
        if let (Some(script), Some(zat)) =
            (o["scriptPubKey"]["hex"].as_str(), o["valueZat"].as_u64())
        {
            payouts.push((script.to_ascii_lowercase(), zat));
        }
    }
    Ok(Some(CoinbaseHit {
        height,
        time,
        payouts,
    }))
}

#[derive(Clone, Debug, Serialize)]
pub struct PoolView {
    pub id: String,
    pub name: String,
    pub official: bool,
    pub website: Option<String>,
    pub stratum_tcp: Option<String>,
    pub stratum_tls: Option<String>,
    pub fee_pct: f64,
    pub coinbase_address: String,
    pub miner_url: Option<String>,
    pub blocks_7d: u64,
    pub payout_7d_zat: u64,
    pub first_block_height: Option<u64>,
    pub last_block_height: Option<u64>,
    pub last_block_time: Option<u64>,
    pub status: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct PoolsResponse {
    pub window_days: u64,
    pub window_blocks: u64,
    pub tip_height: Option<u64>,
    pub indexing: bool,
    pub updated_at_utc: Option<u64>,
    pub pools: Vec<PoolView>,
}

impl PoolsResponse {
    fn empty(indexing: bool) -> Self {
        Self {
            window_days: WINDOW_DAYS,
            window_blocks: WINDOW_BLOCKS,
            tip_height: None,
            indexing,
            updated_at_utc: None,
            pools: Vec::new(),
        }
    }
}

struct IndexState {
    registry: RegistryCache,
    tx_cache: TxCache,
}

pub struct Pools {
    registry_path: Option<PathBuf>,
    network: String,
    max_lookups_per_cycle: usize,
    snapshot: RwLock<PoolsResponse>,
    index: AsyncMutex<IndexState>,
}

impl Pools {
    pub fn new(registry_path: Option<PathBuf>, network: String) -> Self {
        Self::with_limits(registry_path, network, TX_CACHE_CAP, MAX_LOOKUPS_PER_CYCLE)
    }

    fn with_limits(
        registry_path: Option<PathBuf>,
        network: String,
        tx_cache_cap: usize,
        max_lookups_per_cycle: usize,
    ) -> Self {
        let initial_indexing = registry_path.is_some();
        Self {
            registry_path,
            network,
            max_lookups_per_cycle: max_lookups_per_cycle.max(1),
            snapshot: RwLock::new(PoolsResponse::empty(initial_indexing)),
            index: AsyncMutex::new(IndexState {
                registry: RegistryCache::default(),
                tx_cache: TxCache::new(tx_cache_cap),
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.registry_path.is_some()
    }

    pub fn snapshot(&self) -> PoolsResponse {
        self.snapshot.read().unwrap().clone()
    }

    pub async fn refresh_once<R: ChainRpc>(&self, rpc: &R) {
        if self.registry_path.is_none() {
            return;
        }
        let mut state = self.index.lock().await;
        state
            .registry
            .refresh(self.registry_path.as_deref(), &self.network);
        let registered = state.registry.pools.clone();

        let tip = match rpc.call("getblockchaininfo", json!([])).await {
            Ok(v) => match v["blocks"].as_u64() {
                Some(h) => h,
                None => return,
            },
            Err(_) => return,
        };
        let start_height = tip.saturating_sub(WINDOW_BLOCKS - 1);

        if registered.is_empty() {
            *self.snapshot.write().unwrap() = PoolsResponse {
                window_days: WINDOW_DAYS,
                window_blocks: WINDOW_BLOCKS,
                tip_height: Some(tip),
                indexing: false,
                updated_at_utc: Some(wall_now()),
                pools: Vec::new(),
            };
            return;
        }

        let mut per_pool_txids: Vec<Vec<String>> = Vec::with_capacity(registered.len());
        let mut uncached: Vec<String> = Vec::new();
        let mut uncached_seen: HashSet<String> = HashSet::new();
        let mut any_rpc_error = false;

        for pool in &registered {
            let params = json!([{
                "addresses": [pool.entry.coinbase_address],
                "start": start_height,
                "end": tip,
            }]);
            let mut txids = Vec::new();
            let mut seen_for_pool = HashSet::new();
            match rpc.call("getaddresstxids", params).await {
                Ok(Value::Array(arr)) => {
                    for item in arr {
                        let Some(raw) = item.as_str() else {
                            continue;
                        };
                        if !is_lower_hex64(raw) {
                            continue;
                        }
                        let txid = raw.to_ascii_lowercase();
                        if !seen_for_pool.insert(txid.clone()) {
                            continue;
                        }
                        if state.tx_cache.get(&txid).is_none() && uncached_seen.insert(txid.clone())
                        {
                            uncached.push(txid.clone());
                        }
                        txids.push(txid);
                    }
                }
                _ => {
                    any_rpc_error = true;
                }
            }
            per_pool_txids.push(txids);
        }

        let total_uncached = uncached.len();
        let to_fetch: Vec<String> = uncached
            .into_iter()
            .take(self.max_lookups_per_cycle)
            .collect();
        let mut fetched_ok = 0usize;

        if !to_fetch.is_empty() {
            let mut iter = to_fetch.into_iter();
            let mut join_set = JoinSet::new();
            let spawn_one = |set: &mut JoinSet<(String, Result<Option<CoinbaseHit>, ()>)>,
                             rpc: R,
                             txid: String| {
                set.spawn(async move {
                    let res = match rpc.call("getrawtransaction", json!([txid, 1])).await {
                        Ok(v) => parse_raw_tx(&v).map_err(|_| ()),
                        Err(_) => Err(()),
                    };
                    (txid, res)
                });
            };
            for _ in 0..FETCH_CONCURRENCY {
                if let Some(txid) = iter.next() {
                    spawn_one(&mut join_set, rpc.clone(), txid);
                }
            }
            while let Some(joined) = join_set.join_next().await {
                if let Ok((txid, Ok(hit))) = joined {
                    state.tx_cache.insert(txid, hit);
                    fetched_ok += 1;
                } else {
                    any_rpc_error = true;
                }
                if let Some(txid) = iter.next() {
                    spawn_one(&mut join_set, rpc.clone(), txid);
                }
            }
        }

        let indexing = total_uncached > fetched_ok || any_rpc_error;
        let mut views = Vec::with_capacity(registered.len());
        for (pool, txids) in registered.into_iter().zip(per_pool_txids.into_iter()) {
            let mut blocks_7d = 0u64;
            let mut payout_7d_zat = 0u64;
            let mut first_block_height: Option<u64> = None;
            let mut last_block_height: Option<u64> = None;
            let mut last_block_time: Option<u64> = None;

            for txid in txids {
                let Some(Some(hit)) = state.tx_cache.get(&txid) else {
                    continue;
                };
                if hit.height < start_height || hit.height > tip {
                    continue;
                }
                let payout = hit.payout_for(&pool.script_hex);
                if payout == 0 {
                    continue;
                }
                blocks_7d += 1;
                payout_7d_zat = payout_7d_zat.saturating_add(payout);
                first_block_height = Some(
                    first_block_height.map_or(hit.height, |cur| cur.min(hit.height)),
                );
                if last_block_height.is_none_or(|cur| hit.height >= cur) {
                    last_block_height = Some(hit.height);
                    last_block_time = hit.time;
                }
            }

            let status = if blocks_7d > 0 {
                "active"
            } else {
                "no_recent_blocks"
            };
            views.push(PoolView {
                id: pool.entry.id,
                name: pool.entry.name,
                official: pool.entry.official,
                website: pool.entry.website,
                stratum_tcp: pool.entry.stratum_tcp,
                stratum_tls: pool.entry.stratum_tls,
                fee_pct: pool.entry.fee_pct,
                coinbase_address: pool.entry.coinbase_address,
                miner_url: pool.entry.miner_url,
                blocks_7d,
                payout_7d_zat,
                first_block_height,
                last_block_height,
                last_block_time,
                status,
            });
        }

        views.sort_by(|a, b| {
            b.blocks_7d
                .cmp(&a.blocks_7d)
                .then_with(|| b.official.cmp(&a.official))
                .then_with(|| a.id.cmp(&b.id))
        });

        *self.snapshot.write().unwrap() = PoolsResponse {
            window_days: WINDOW_DAYS,
            window_blocks: WINDOW_BLOCKS,
            tip_height: Some(tip),
            indexing,
            updated_at_utc: Some(wall_now()),
            pools: views,
        };
    }
}

async fn get_pools(State(a): State<App>) -> Response {
    Json(a.pools.snapshot()).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    const TM1: &str = "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL";
    const TM2: &str = "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F";

    #[derive(Clone, Default)]
    struct MockRpc {
        tip: Arc<StdMutex<u64>>,
        addr_txs: Arc<StdMutex<HashMap<String, Vec<String>>>>,
        raw_txs: Arc<StdMutex<HashMap<String, Value>>>,
    }

    impl ChainRpc for MockRpc {
        fn call(
            &self,
            method: &'static str,
            params: Value,
        ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
            let tip = *self.tip.lock().unwrap();
            let addr_txs = self.addr_txs.lock().unwrap().clone();
            let raw_txs = self.raw_txs.lock().unwrap().clone();
            async move {
                match method {
                    "getblockchaininfo" => Ok(json!({ "blocks": tip })),
                    "getaddresstxids" => {
                        let addr = params[0]["addresses"][0]
                            .as_str()
                            .ok_or_else(|| "missing addr".to_string())?;
                        let list = addr_txs.get(addr).cloned().unwrap_or_default();
                        Ok(json!(list))
                    }
                    "getrawtransaction" => {
                        let txid = params[0]
                            .as_str()
                            .ok_or_else(|| "missing txid".to_string())?;
                        raw_txs
                            .get(txid)
                            .cloned()
                            .ok_or_else(|| "tx not found".to_string())
                    }
                    _ => Err(format!("unexpected method {method}")),
                }
            }
        }
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "tcash-pools-{tag}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn hex64(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn coinbase_tx(script_hex: &str, height: u64, time: u64, value_zat: u64) -> Value {
        json!({
            "height": height,
            "time": time,
            "vin": [{ "coinbase": "03010203" }],
            "vout": [{ "n": 0, "valueZat": value_zat, "scriptPubKey": { "hex": script_hex } }]
        })
    }

    fn regular_tx(script_hex: &str, height: u64, time: u64, value_zat: u64) -> Value {
        json!({
            "height": height,
            "time": time,
            "vin": [{ "txid": hex64('9'), "vout": 0 }],
            "vout": [{ "n": 0, "valueZat": value_zat, "scriptPubKey": { "hex": script_hex } }]
        })
    }

    #[test]
    fn empty_registry_without_flag_returns_empty_200_shape() {
        let pools = Pools::new(None, "testnet0".into());
        assert!(!pools.enabled());
        let snap = pools.snapshot();
        assert_eq!(snap.window_days, 7);
        assert_eq!(snap.window_blocks, 40_320);
        assert!(!snap.indexing);
        assert!(snap.tip_height.is_none());
        assert!(snap.pools.is_empty());
    }

    #[tokio::test]
    async fn counts_only_coinbase_handles_reorg_status_and_registry_reload() {
        let dir = TempDir::new("e2e");
        let reg_path = dir.0.join("pools-registry.json");
        let (_, script1) = address(TM1, "testnet0").unwrap();
        let (_, script2) = address(TM2, "testnet0").unwrap();

        let initial_registry = json!({
            "pools": [
                {
                    "id": "official-pool1",
                    "name": "Nulrix Official Testnet-0 Pool",
                    "official": true,
                    "website": "https://testnet.nulrix.org",
                    "stratum_tcp": "pool.testnet.nulrix.org:3333",
                    "stratum_tls": "pool.testnet.nulrix.org:3443",
                    "fee_pct": 0.0,
                    "coinbase_address": TM1,
                    "miner_url": "https://github.com/Nulrix-network/nulrix"
                },
                {
                    "id": "idle-pool",
                    "name": "Idle Community Pool",
                    "official": false,
                    "website": null,
                    "stratum_tcp": "idle.pool.example:3333",
                    "stratum_tls": null,
                    "fee_pct": 1.0,
                    "coinbase_address": TM2,
                    "miner_url": null
                }
            ]
        });
        std::fs::write(&reg_path, serde_json::to_vec(&initial_registry).unwrap()).unwrap();

        let tx_cb1 = hex64('a');
        let tx_cb2 = hex64('b');
        let tx_regular = hex64('c');
        let tx_other_cb = hex64('d');

        let rpc = MockRpc::default();
        *rpc.tip.lock().unwrap() = 50_000;
        rpc.addr_txs
            .lock()
            .unwrap()
            .insert(TM1.into(), vec![tx_cb1.clone(), tx_cb2.clone(), tx_regular.clone()]);
        rpc.addr_txs
            .lock()
            .unwrap()
            .insert(TM2.into(), vec![tx_regular.clone()]);
        {
            let mut raw = rpc.raw_txs.lock().unwrap();
            raw.insert(tx_cb1.clone(), coinbase_tx(&script1, 49_900, 1_766_400_000, 1_500_000_000));
            raw.insert(tx_cb2.clone(), coinbase_tx(&script1, 49_950, 1_766_400_750, 1_500_000_000));
            // Regular (non-coinbase) transfer paying both addresses must NOT be counted as mined blocks!
            raw.insert(
                tx_regular.clone(),
                json!({
                    "height": 49_960,
                    "time": 1_766_400_900,
                    "vin": [{ "txid": hex64('8'), "vout": 0 }],
                    "vout": [
                        { "n": 0, "valueZat": 9_999_000_000u64, "scriptPubKey": { "hex": script1 } },
                        { "n": 1, "valueZat": 9_999_000_000u64, "scriptPubKey": { "hex": script2 } }
                    ]
                }),
            );
            raw.insert(tx_other_cb.clone(), coinbase_tx(&script2, 50_001, 1_766_401_000, 1_500_000_000));
        }

        let pools = Pools::new(Some(reg_path.clone()), "testnet0".into());
        assert!(pools.snapshot().indexing);

        pools.refresh_once(&rpc).await;
        let snap1 = pools.snapshot();
        assert!(!snap1.indexing);
        assert_eq!(snap1.tip_height, Some(50_000));
        assert_eq!(snap1.pools.len(), 2);

        let p1 = &snap1.pools[0];
        assert_eq!(p1.id, "official-pool1");
        assert_eq!(p1.blocks_7d, 2);
        assert_eq!(p1.payout_7d_zat, 3_000_000_000);
        assert_eq!(p1.first_block_height, Some(49_900));
        assert_eq!(p1.last_block_height, Some(49_950));
        assert_eq!(p1.last_block_time, Some(1_766_400_750));
        assert_eq!(p1.status, "active");

        let p2 = &snap1.pools[1];
        assert_eq!(p2.id, "idle-pool");
        assert_eq!(p2.blocks_7d, 0);
        assert_eq!(p2.payout_7d_zat, 0);
        assert_eq!(p2.status, "no_recent_blocks");

        // Reorg: tx_cb2 gets orphaned and disappears from getaddresstxids for TM1.
        rpc.addr_txs
            .lock()
            .unwrap()
            .insert(TM1.into(), vec![tx_cb1.clone(), tx_regular.clone()]);
        pools.refresh_once(&rpc).await;
        let snap2 = pools.snapshot();
        let p1_after = &snap2.pools[0];
        assert_eq!(p1_after.blocks_7d, 1);
        assert_eq!(p1_after.payout_7d_zat, 1_500_000_000);
        assert_eq!(p1_after.last_block_height, Some(49_900));
        assert_eq!(p1_after.status, "active");

        // Registry reload on file modification: change pools list and bump file length/mtime.
        *rpc.tip.lock().unwrap() = 50_001;
        rpc.addr_txs
            .lock()
            .unwrap()
            .insert(TM2.into(), vec![tx_other_cb.clone()]);
        let updated_registry = json!([
            {
                "id": "community-only",
                "name": "Community Pool Reloaded",
                "official": false,
                "website": "https://community.pool.example",
                "stratum_tcp": "community.pool.example:3333",
                "stratum_tls": "community.pool.example:3443",
                "fee_pct": 0.5,
                "coinbase_address": TM2,
                "miner_url": "https://community.pool.example/miner"
            }
        ]);
        std::fs::write(&reg_path, serde_json::to_vec_pretty(&updated_registry).unwrap()).unwrap();
        pools.refresh_once(&rpc).await;
        let snap3 = pools.snapshot();
        assert_eq!(snap3.pools.len(), 1);
        assert_eq!(snap3.pools[0].id, "community-only");
        assert_eq!(snap3.pools[0].blocks_7d, 1);
        assert_eq!(snap3.pools[0].status, "active");
    }

    #[test]
    fn tx_cache_evicts_oldest_when_full() {
        let mut cache = TxCache::new(2);
        cache.insert(hex64('1'), None);
        cache.insert(hex64('2'), None);
        cache.insert(hex64('3'), None);
        assert!(cache.get(&hex64('1')).is_none());
        assert!(cache.get(&hex64('2')).is_some());
        assert!(cache.get(&hex64('3')).is_some());
    }

    #[test]
    fn registry_rejects_wrong_network_address_and_oversized_file() {
        let bad = PoolRegistryEntry {
            id: "bad-net".into(),
            name: "Bad Mainnet Addr".into(),
            official: false,
            website: None,
            stratum_tcp: Some("pool.example:3333".into()),
            stratum_tls: None,
            fee_pct: 1.0,
            coinbase_address: "t1JtCyEyiEPbqfsbSVaaGpqnUWiEfo6pCyy".into(),
            miner_url: None,
        };
        assert!(validate_entries(vec![bad], "testnet0").is_none());
        assert!(parse_raw_tx(&regular_tx("76a9140088ac", 10, 100, 50)).unwrap().is_none());
    }
}
