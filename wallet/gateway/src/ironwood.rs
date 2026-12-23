//! Read-only Ironwood chain endpoints for wallet scanning.
//!
//! Node RPC contract (read from `node/zebra/zebra-rpc`):
//! * `z_gettreestate "<height>"` -> `{hash,height,time,ironwood:{commitments:{finalRoot,finalState}}}`;
//!   `ironwood` is absent before NU6.3. `finalRoot` is passed through unchanged.
//! * `getblock "<hash>" 1` -> `trees.ironwood.size` (omitted by the node when 0) and `confirmations`
//!   (`-1` when the block is not on the best chain).
//! * `getblock "<hash>" 2` -> per transaction `txid` and `ironwood.actions[]` with `nullifier`,
//!   `cmx`, `ephemeralKey`, `encCiphertext` (hex, exactly as `zebra-rpc` serializes them).
//! * `getblockhash <height>` and `getblockchaininfo` for best-chain membership and the tip.

use super::{App, error};
use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{Arc, Mutex},
};
use tokio::task::JoinSet;

pub const MAX_BLOCKS_LIMIT: u64 = 200;
const DEFAULT_BLOCKS_LIMIT: u64 = 1;
const FETCH_CONCURRENCY: usize = 8;
const MAX_ATTEMPTS: usize = 3;
const CACHE_MAX_BLOCKS: usize = 1024;
const CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
const ZERO_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Minimal node RPC surface, so the scan logic can be tested without a node.
pub trait ChainRpc: Clone + Send + Sync + 'static {
    fn call(
        &self,
        method: &'static str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send;
}

impl ChainRpc for App {
    fn call(
        &self,
        method: &'static str,
        params: Value,
    ) -> impl Future<Output = Result<Value, String>> + Send {
        async move { self.rpc_call(method, params).await }
    }
}

#[derive(Debug, PartialEq)]
pub enum IwError {
    BadRequest(String),
    NotFound(String),
    Upstream(String),
    Reorg,
}

impl IwError {
    fn upstream(e: impl Into<String>) -> Self {
        Self::Upstream(e.into())
    }
}

impl IntoResponse for IwError {
    fn into_response(self) -> Response {
        match self {
            Self::BadRequest(m) => error(StatusCode::BAD_REQUEST, m),
            Self::NotFound(m) => error(StatusCode::NOT_FOUND, m),
            Self::Upstream(m) => error(StatusCode::BAD_GATEWAY, m),
            Self::Reorg => error(
                StatusCode::SERVICE_UNAVAILABLE,
                "chain reorganized during request; retry",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IronwoodAction {
    pub nullifier: String,
    pub cmx: String,
    pub ephemeral_key: String,
    pub enc_ciphertext: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct IronwoodTx {
    pub txid: String,
    pub actions: Vec<IronwoodAction>,
}

/// Immutable per block hash, hence safe to cache keyed by hash alone.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ScanBlock {
    pub height: u64,
    pub hash: String,
    pub prev_hash: String,
    pub time: i64,
    /// Only transactions with at least one Ironwood action; omitted when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub txs: Vec<IronwoodTx>,
}

impl ScanBlock {
    fn approx_bytes(&self) -> usize {
        256 + self
            .txs
            .iter()
            .map(|t| 96 + t.actions.len() * (64 * 3 + 1160 + 128))
            .sum::<usize>()
    }
}

/// Bounded FIFO cache keyed by canonical (display-order lowercase hex) block hash.
pub struct BlockCache {
    map: HashMap<String, (Arc<ScanBlock>, usize)>,
    order: VecDeque<String>,
    bytes: usize,
    max_blocks: usize,
    max_bytes: usize,
}

impl BlockCache {
    pub fn new(max_blocks: usize, max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_blocks,
            max_bytes,
        }
    }
    pub fn default_bounds() -> Self {
        Self::new(CACHE_MAX_BLOCKS, CACHE_MAX_BYTES)
    }
    pub fn get(&self, hash: &str) -> Option<Arc<ScanBlock>> {
        self.map.get(hash).map(|(b, _)| b.clone())
    }
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn insert(&mut self, block: Arc<ScanBlock>) {
        let size = block.approx_bytes();
        if size > self.max_bytes || self.map.contains_key(&block.hash) {
            return;
        }
        while !self.order.is_empty()
            && (self.map.len() >= self.max_blocks || self.bytes + size > self.max_bytes)
        {
            if let Some(old) = self.order.pop_front()
                && let Some((_, s)) = self.map.remove(&old)
            {
                self.bytes -= s;
            }
        }
        self.order.push_back(block.hash.clone());
        self.bytes += size;
        self.map.insert(block.hash.clone(), (block, size));
    }
}

type SharedCache = Arc<Mutex<BlockCache>>;

fn lock(c: &SharedCache) -> std::sync::MutexGuard<'_, BlockCache> {
    c.lock().unwrap_or_else(|e| e.into_inner())
}

fn hex_field(v: &Value, len_bytes: usize) -> Option<String> {
    let s = v.as_str()?;
    (s.len() == len_bytes * 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| s.to_ascii_lowercase())
}

fn parse_actions(ironwood: &Value) -> Result<Vec<IronwoodAction>, String> {
    let Some(actions) = ironwood.get("actions").and_then(Value::as_array) else {
        return Err("missing Ironwood actions".into());
    };
    actions
        .iter()
        .map(|a| {
            Ok(IronwoodAction {
                nullifier: hex_field(&a["nullifier"], 32).ok_or("invalid Ironwood nullifier")?,
                cmx: hex_field(&a["cmx"], 32).ok_or("invalid Ironwood cmx")?,
                ephemeral_key: hex_field(&a["ephemeralKey"], 32)
                    .ok_or("invalid Ironwood ephemeral key")?,
                enc_ciphertext: hex_field(&a["encCiphertext"], 580)
                    .ok_or("invalid Ironwood ciphertext")?,
            })
        })
        .collect::<Result<_, &str>>()
        .map_err(str::to_string)
}

/// Parses a `getblock` verbosity-2 object. Returns the block and the node's `confirmations`.
pub fn parse_block(v: &Value) -> Result<(ScanBlock, i64), String> {
    let hash = hex_field(&v["hash"], 32).ok_or("invalid block hash")?;
    let height = v["height"].as_u64().ok_or("missing block height")?;
    let prev_hash = match hex_field(&v["previousblockhash"], 32) {
        Some(p) => p,
        None if height == 0 && v.get("previousblockhash").is_none() => ZERO_HASH.to_string(),
        None => return Err("invalid previous block hash".into()),
    };
    let time = v["time"].as_i64().ok_or("missing block time")?;
    let confirmations = v["confirmations"].as_i64().ok_or("missing confirmations")?;
    let txs = v["tx"].as_array().ok_or("missing block transactions")?;
    let mut out = Vec::new();
    for tx in txs {
        if !tx.is_object() {
            return Err("node returned transaction IDs instead of objects".into());
        }
        let Some(ironwood) = tx.get("ironwood").filter(|i| !i.is_null()) else {
            continue;
        };
        let actions = parse_actions(ironwood)?;
        if actions.is_empty() {
            continue;
        }
        out.push(IronwoodTx {
            txid: hex_field(&tx["txid"], 32).ok_or("invalid transaction ID")?,
            actions,
        });
    }
    Ok((
        ScanBlock {
            height,
            hash,
            prev_hash,
            time,
            txs: out,
        },
        confirmations,
    ))
}

async fn tip<R: ChainRpc>(rpc: &R) -> Result<(u64, String), IwError> {
    let r = rpc
        .call("getblockchaininfo", json!([]))
        .await
        .map_err(IwError::upstream)?;
    Ok((
        r["blocks"]
            .as_u64()
            .ok_or_else(|| IwError::upstream("missing chain height"))?,
        hex_field(&r["bestblockhash"], 32)
            .ok_or_else(|| IwError::upstream("missing best block hash"))?,
    ))
}

async fn hash_at<R: ChainRpc>(rpc: &R, height: u64) -> Result<String, IwError> {
    let v = rpc
        .call("getblockhash", json!([height]))
        .await
        .map_err(IwError::upstream)?;
    hex_field(&v, 32).ok_or_else(|| IwError::upstream("invalid block hash from node"))
}

async fn fetch_block<R: ChainRpc>(
    rpc: &R,
    cache: &SharedCache,
    hash: &str,
    height: u64,
) -> Result<Arc<ScanBlock>, IwError> {
    if let Some(b) = lock(cache).get(hash) {
        return Ok(b);
    }
    let v = rpc
        .call("getblock", json!([hash, 2]))
        .await
        .map_err(IwError::upstream)?;
    let (block, confirmations) = parse_block(&v).map_err(IwError::Upstream)?;
    if block.hash != hash || block.height != height {
        return Err(IwError::Reorg);
    }
    if confirmations < 0 {
        // The block left the best chain between getblockhash and getblock.
        return Err(IwError::Reorg);
    }
    let block = Arc::new(block);
    lock(cache).insert(block.clone());
    Ok(block)
}

#[derive(Debug, PartialEq, Serialize)]
pub struct BlocksResponse {
    pub tip_height: u64,
    pub from: u64,
    pub to: u64,
    pub start_prev_hash: String,
    pub end_hash: String,
    pub blocks: Vec<Arc<ScanBlock>>,
}

async fn blocks_once<R: ChainRpc>(
    rpc: &R,
    cache: &SharedCache,
    from: u64,
    limit: u64,
) -> Result<BlocksResponse, IwError> {
    let (tip_height, _) = tip(rpc).await?;
    if from > tip_height {
        return Err(IwError::BadRequest(format!(
            "from is above the chain tip ({tip_height})"
        )));
    }
    let to = from.saturating_add(limit - 1).min(tip_height);
    let end_hash = hash_at(rpc, to).await?;
    let count = (to - from + 1) as usize;
    let mut blocks: Vec<Option<Arc<ScanBlock>>> = vec![None; count];
    // A warm suffix can follow parent hashes from a single canonical end hash.
    // Never reuse a canonical-by-height assumption across requests.
    let mut hash = end_hash.clone();
    let mut missing = count;
    {
        let cached = lock(cache);
        while missing > 0 {
            let Some(block) = cached.get(&hash) else {
                break;
            };
            if block.height != from + missing as u64 - 1 {
                return Err(IwError::Reorg);
            }
            hash = block.prev_hash.clone();
            missing -= 1;
            blocks[missing] = Some(block);
        }
    }
    for chunk in (0..missing).step_by(FETCH_CONCURRENCY) {
        let mut set = JoinSet::new();
        for i in chunk..(chunk + FETCH_CONCURRENCY).min(missing) {
            let (rpc, cache) = (rpc.clone(), cache.clone());
            let height = from + i as u64;
            let known = (i + 1 == missing).then(|| hash.clone());
            set.spawn(async move {
                let hash = hash_at(&rpc, height).await?;
                if known.is_some_and(|h| h != hash) {
                    return Err(IwError::Reorg);
                }
                Ok::<_, IwError>((i, fetch_block(&rpc, &cache, &hash, height).await?))
            });
        }
        while let Some(joined) = set.join_next().await {
            let (i, block) = joined.map_err(|_| IwError::upstream("block fetch task failed"))??;
            blocks[i] = Some(block);
        }
    }
    let blocks: Vec<Arc<ScanBlock>> = blocks.into_iter().flatten().collect();
    // Contiguity: every block must be the child of the previous one. Together with the final
    // best-chain check of the last block this proves the whole range is one best-chain path.
    if blocks.windows(2).any(|w| w[1].prev_hash != w[0].hash) {
        return Err(IwError::Reorg);
    }
    if blocks[count - 1].hash != end_hash || hash_at(rpc, to).await? != end_hash {
        return Err(IwError::Reorg);
    }
    Ok(BlocksResponse {
        tip_height,
        from,
        to,
        start_prev_hash: blocks[0].prev_hash.clone(),
        end_hash: blocks[blocks.len() - 1].hash.clone(),
        blocks,
    })
}

pub async fn blocks_range<R: ChainRpc>(
    rpc: &R,
    cache: &SharedCache,
    from: u64,
    limit: u64,
) -> Result<BlocksResponse, IwError> {
    if !(1..=u64::from(u32::MAX)).contains(&from) {
        return Err(IwError::BadRequest(
            "from must be a positive block height".into(),
        ));
    }
    if !(1..=MAX_BLOCKS_LIMIT).contains(&limit) {
        return Err(IwError::BadRequest(format!(
            "limit must be between 1 and {MAX_BLOCKS_LIMIT}"
        )));
    }
    for _ in 0..MAX_ATTEMPTS {
        match blocks_once(rpc, cache, from, limit).await {
            Err(IwError::Reorg) => continue,
            other => return other,
        }
    }
    Err(IwError::Reorg)
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TreestateResponse {
    pub height: u64,
    pub hash: String,
    pub ironwood_root_hex: String,
    pub ironwood_size: u64,
}

async fn treestate_once<R: ChainRpc>(rpc: &R, height: u64) -> Result<TreestateResponse, IwError> {
    let (tip_height, _) = tip(rpc).await?;
    if height > tip_height {
        return Err(IwError::NotFound(format!(
            "height is above the chain tip ({tip_height})"
        )));
    }
    let ts = rpc
        .call("z_gettreestate", json!([height.to_string()]))
        .await
        .map_err(IwError::upstream)?;
    let hash =
        hex_field(&ts["hash"], 32).ok_or_else(|| IwError::upstream("invalid treestate hash"))?;
    if ts["height"].as_u64() != Some(height) {
        return Err(IwError::Reorg);
    }
    if ts["ironwood"].is_null() {
        return Err(IwError::NotFound(
            "no Ironwood treestate at this height (pool not active yet)".into(),
        ));
    };
    let root = hex_field(&ts["ironwood"]["commitments"]["finalRoot"], 32)
        .ok_or_else(|| IwError::upstream("invalid Ironwood treestate root"))?;
    let block = rpc
        .call("getblock", json!([hash, 1]))
        .await
        .map_err(IwError::upstream)?;
    if hex_field(&block["hash"], 32).as_deref() != Some(hash.as_str())
        || block["confirmations"].as_i64().is_none_or(|c| c < 0)
    {
        return Err(IwError::Reorg);
    }
    // The node omits `trees.ironwood` while the tree is empty.
    let size = block["trees"]["ironwood"]["size"].as_u64().unwrap_or(0);
    if hash_at(rpc, height).await? != hash {
        return Err(IwError::Reorg);
    }
    Ok(TreestateResponse {
        height,
        hash,
        ironwood_root_hex: root,
        ironwood_size: size,
    })
}

pub async fn treestate_at<R: ChainRpc>(rpc: &R, height: u64) -> Result<TreestateResponse, IwError> {
    for _ in 0..MAX_ATTEMPTS {
        match treestate_once(rpc, height).await {
            Err(IwError::Reorg) => continue,
            other => return other,
        }
    }
    Err(IwError::Reorg)
}

#[derive(Deserialize)]
pub struct BlocksQuery {
    from: u64,
    limit: Option<u64>,
}

pub async fn treestate(State(a): State<App>, Path(height): Path<String>) -> Response {
    let Ok(height) = height.parse::<u32>() else {
        return error(
            StatusCode::BAD_REQUEST,
            "height must be a non-negative integer",
        );
    };
    match treestate_at(&a, u64::from(height)).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => e.into_response(),
    }
}

pub async fn blocks(
    State(a): State<App>,
    q: Result<Query<BlocksQuery>, QueryRejection>,
) -> Response {
    let Ok(Query(q)) = q else {
        return error(
            StatusCode::BAD_REQUEST,
            "from (integer) and optional limit (integer) are required",
        );
    };
    let limit = q.limit.unwrap_or(DEFAULT_BLOCKS_LIMIT);
    match blocks_range(&a, &a.ironwood_cache, q.from, limit).await {
        Ok(r) => Json(r).into_response(),
        Err(e) => e.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(chain: u64, n: u64) -> String {
        format!("{:032x}{:032x}", chain, n)
    }
    fn action(n: u64) -> Value {
        json!({
            "cv": h(9, n), "rk": h(9, n), "spendAuthSig": "00".repeat(64), "outCiphertext": "00".repeat(80),
            "nullifier": h(1, n), "cmx": h(2, n), "ephemeralKey": h(3, n),
            "encCiphertext": "AB".repeat(580),
        })
    }
    fn block(chain: u64, height: u64, with_tx: bool) -> Value {
        let mut tx = vec![json!({"txid": h(7, height), "vin": []})];
        if with_tx {
            tx.push(json!({"txid": h(8, height), "ironwood": {"actions": [action(height), action(height + 1000)]}}));
            tx.push(json!({"txid": h(6, height), "ironwood": {"actions": []}}));
        }
        let mut v = json!({
            "hash": h(chain, height), "height": height, "time": 1000 + height,
            "confirmations": 1, "tx": tx, "trees": {"ironwood": {"size": height * 2}},
        });
        if height > 0 {
            v["previousblockhash"] = json!(h(chain, height - 1));
        }
        v
    }

    #[derive(Default)]
    struct State {
        best: Vec<Value>,
        /// All known blocks by hash (best chain and stale).
        all: HashMap<String, Value>,
        getblock_calls: usize,
        swap: Option<(usize, Vec<Value>)>,
    }
    #[derive(Clone, Default)]
    struct Mock(Arc<Mutex<State>>);
    impl Mock {
        fn new(chain: &[Value]) -> Self {
            let m = Mock::default();
            m.set_best(chain.to_vec());
            m
        }
        fn set_best(&self, chain: Vec<Value>) {
            let mut s = self.0.lock().unwrap();
            for b in &chain {
                s.all.insert(b["hash"].as_str().unwrap().into(), b.clone());
            }
            s.best = chain;
        }
        fn getblock_calls(&self) -> usize {
            self.0.lock().unwrap().getblock_calls
        }
    }
    impl ChainRpc for Mock {
        fn call(
            &self,
            method: &'static str,
            params: Value,
        ) -> impl Future<Output = Result<Value, String>> + Send {
            let this = self.clone();
            async move {
                let mut s = this.0.lock().unwrap();
                let tip = s.best.len() as u64 - 1;
                match method {
                    "getblockchaininfo" => {
                        Ok(json!({"blocks": tip, "bestblockhash": s.best[tip as usize]["hash"]}))
                    }
                    "getblockhash" => s
                        .best
                        .get(params[0].as_u64().unwrap() as usize)
                        .map(|b| b["hash"].clone())
                        .ok_or("Block not found".into()),
                    "getblock" => {
                        s.getblock_calls += 1;
                        let n = s.getblock_calls;
                        let hash = params[0].as_str().unwrap().to_string();
                        let mut b = s.all.get(&hash).cloned().ok_or("Block not found")?;
                        let on_best = s.best.iter().any(|x| x["hash"] == b["hash"]);
                        b["confirmations"] = json!(if on_best { 1 } else { -1 });
                        if params[1] == 1 {
                            b["tx"] = json!([]);
                        }
                        if let Some((at, alt)) = s.swap.clone()
                            && n == at
                        {
                            s.swap = None;
                            for x in &alt {
                                s.all.insert(x["hash"].as_str().unwrap().into(), x.clone());
                            }
                            s.best = alt;
                        }
                        Ok(b)
                    }
                    "z_gettreestate" => {
                        let height = params[0].as_str().unwrap().parse::<usize>().unwrap();
                        let b = &s.best[height];
                        let mut out = json!({"hash": b["hash"], "height": height, "time": 1});
                        if height >= 3 {
                            out["ironwood"] = json!({"commitments": {"finalRoot": h(5, height as u64), "finalState": "00"}});
                        }
                        Ok(out)
                    }
                    _ => Err("unexpected method".into()),
                }
            }
        }
    }

    fn cache() -> SharedCache {
        Arc::new(Mutex::new(BlockCache::default_bounds()))
    }
    fn chain(id: u64, n: u64) -> Vec<Value> {
        (0..n).map(|i| block(id, i, i % 2 == 1)).collect()
    }

    #[tokio::test]
    async fn range_shape_and_empty_blocks() {
        let rpc = Mock::new(&chain(1, 6));
        let r = blocks_range(&rpc, &cache(), 1, 3).await.unwrap();
        assert_eq!((r.tip_height, r.from, r.to), (5, 1, 3));
        assert_eq!(r.start_prev_hash, h(1, 0));
        assert_eq!(r.end_hash, h(1, 3));
        assert_eq!(r.blocks.len(), 3);
        let j = serde_json::to_value(&r).unwrap();
        // empty-action block 2 keeps its header but omits txs
        assert!(j["blocks"][1].get("txs").is_none());
        assert_eq!(j["blocks"][1]["prev_hash"], h(1, 1));
        let tx = &j["blocks"][0]["txs"];
        assert_eq!(
            tx.as_array().unwrap().len(),
            1,
            "txs without actions are dropped"
        );
        assert_eq!(tx[0]["txid"], h(8, 1));
        let a = &tx[0]["actions"][0];
        assert_eq!(a["nullifier"], h(1, 1));
        assert_eq!(a["cmx"], h(2, 1));
        assert_eq!(a["ephemeral_key"], h(3, 1));
        assert_eq!(a["enc_ciphertext"], "ab".repeat(580));
    }

    #[tokio::test]
    async fn from_one_links_to_genesis_and_to_clamped_to_tip() {
        let rpc = Mock::new(&chain(1, 3));
        let r = blocks_range(&rpc, &cache(), 1, 200).await.unwrap();
        assert_eq!((r.from, r.to), (1, 2));
        assert_eq!(r.start_prev_hash, h(1, 0));
    }

    #[tokio::test]
    async fn bounds_are_enforced() {
        let rpc = Mock::new(&chain(1, 3));
        for limit in [0, 201] {
            assert!(matches!(
                blocks_range(&rpc, &cache(), 1, limit).await,
                Err(IwError::BadRequest(_))
            ));
        }
        assert!(blocks_range(&rpc, &cache(), 1, 200).await.is_ok());
        assert!(matches!(
            blocks_range(&rpc, &cache(), 0, 1).await,
            Err(IwError::BadRequest(_))
        ));
        assert!(matches!(
            blocks_range(&rpc, &cache(), 3, 1).await,
            Err(IwError::BadRequest(_))
        ));
    }

    #[tokio::test]
    async fn cache_avoids_refetch() {
        let rpc = Mock::new(&chain(1, 6));
        let c = cache();
        blocks_range(&rpc, &c, 1, 5).await.unwrap();
        assert_eq!(rpc.getblock_calls(), 5);
        blocks_range(&rpc, &c, 2, 3).await.unwrap();
        assert_eq!(rpc.getblock_calls(), 5);
        assert_eq!(lock(&c).len(), 5);
    }

    #[tokio::test]
    async fn reorg_during_fetch_is_retried() {
        let rpc = Mock::new(&chain(1, 6));
        // chain 2 shares heights 0..=2 with chain 1 and forks after
        let mut alt = chain(1, 3);
        alt.extend((3..7).map(|i| {
            let mut b = block(2, i, true);
            b["previousblockhash"] = json!(h(if i == 3 { 1 } else { 2 }, i - 1));
            b
        }));
        rpc.0.lock().unwrap().swap = Some((2, alt));
        let r = blocks_range(&rpc, &cache(), 1, 5).await.unwrap();
        assert_eq!(r.tip_height, 6);
        assert_eq!(r.end_hash, h(2, 5));
        assert!(r.blocks.windows(2).all(|w| w[1].prev_hash == w[0].hash));
    }

    #[tokio::test]
    async fn broken_linkage_is_rejected() {
        let mut c = chain(1, 4);
        c[2]["previousblockhash"] = json!(h(9, 1));
        let rpc = Mock::new(&c);
        assert_eq!(
            blocks_range(&rpc, &cache(), 1, 4).await,
            Err(IwError::Reorg)
        );
    }

    #[tokio::test]
    async fn treestate_passthrough_and_pre_activation() {
        let rpc = Mock::new(&chain(1, 6));
        let t = treestate_at(&rpc, 4).await.unwrap();
        assert_eq!(
            t,
            TreestateResponse {
                height: 4,
                hash: h(1, 4),
                ironwood_root_hex: h(5, 4),
                ironwood_size: 8
            }
        );
        assert!(matches!(
            treestate_at(&rpc, 1).await,
            Err(IwError::NotFound(_))
        ));
        assert!(matches!(
            treestate_at(&rpc, 99).await,
            Err(IwError::NotFound(_))
        ));
    }

    #[test]
    fn parse_rejects_bad_data() {
        let mut b = block(1, 3, true);
        b["tx"][1]["ironwood"]["actions"][0]["cmx"] = json!("zz");
        assert!(parse_block(&b).is_err());
        let mut b = block(1, 3, true);
        b["tx"] = json!([h(7, 3)]);
        assert!(parse_block(&b).unwrap_err().contains("transaction IDs"));
    }

    #[test]
    fn cache_is_bounded() {
        let mut c = BlockCache::new(2, usize::MAX);
        for i in 0..5u64 {
            c.insert(Arc::new(parse_block(&block(1, i, false)).unwrap().0));
        }
        assert_eq!(c.len(), 2);
        assert!(c.get(&h(1, 4)).is_some() && c.get(&h(1, 0)).is_none());
    }
}
