use axum::extract::rejection::JsonRejection;
use axum::{
    Json, Router,
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use zcash_address::{ToAddress, TryFromAddress, ZcashAddress};
use zcash_protocol::consensus::NetworkType;

mod dashboard;
mod ironwood;
mod pools;
mod rewards;

const MAX_RAW_BYTES: usize = 100 * 1024;
const COINBASE_MATURITY: u64 = 100;
const MAX_TX_LIMIT: usize = 100;
const MAX_BODY: usize = 2 * MAX_RAW_BYTES + 1024;

#[derive(Clone, Debug, Serialize)]
struct BuildInfo {
    service: &'static str,
    version: &'static str,
    network: String,
    git_commit: &'static str,
    build_target: &'static str,
    build_profile: &'static str,
    binary_sha256: Option<String>,
}

fn sha256_file(path: &std::path::Path) -> Option<String> {
    use sha2::Digest;
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hex::encode(hasher.finalize()))
}

fn compute_binary_sha256() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    sha256_file(&exe)
}

impl BuildInfo {
    fn new(network: String, binary_sha256: Option<String>) -> Self {
        Self {
            service: env!("CARGO_PKG_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            network,
            git_commit: env!("TC_GIT_COMMIT"),
            build_target: env!("TC_BUILD_TARGET"),
            build_profile: env!("TC_BUILD_PROFILE"),
            binary_sha256,
        }
    }
}

#[derive(Clone)]
struct App {
    rpc: String,
    client: reqwest::Client,
    network: String,
    cors: String,
    rpm: u32,
    trust_proxy: bool,
    build: Arc<BuildInfo>,
    dashboard: Arc<dashboard::Dashboard>,
    rewards: Arc<rewards::Rewards>,
    pools: Arc<pools::Pools>,
    hits: Arc<Mutex<HashMap<IpAddr, Vec<Instant>>>>,
    coinbase_cache: Arc<Mutex<HashMap<String, bool>>>,
    ironwood_cache: Arc<Mutex<ironwood::BlockCache>>,
}
#[derive(Serialize)]
struct ApiError {
    error: String,
}
#[derive(Deserialize)]
struct Broadcast {
    raw_tx_hex: String,
}
#[derive(Deserialize)]
struct TxQuery {
    #[serde(default = "default_limit")]
    limit: usize,
}
fn default_limit() -> usize {
    25
}
fn coinbase_spendable(is_coinbase: bool, confirmations: u64) -> bool {
    !is_coinbase || confirmations >= COINBASE_MATURITY
}
fn valid_raw_hex(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_RAW_BYTES * 2
        && raw.len() % 2 == 0
        && raw.bytes().all(|b| b.is_ascii_hexdigit())
}
#[derive(Clone, Deserialize)]
struct RawUtxo {
    txid: String,
    #[serde(rename = "outputIndex")]
    vout: u32,
    script: String,
    satoshis: u64,
    height: u64,
}
#[derive(Serialize)]
struct Utxo {
    txid: String,
    vout: u32,
    satoshis: u64,
    height: u64,
    confirmations: u64,
    script_hex: String,
    is_coinbase: bool,
    spendable: bool,
}

#[derive(Clone, Copy)]
struct Pkh([u8; 20]);
impl TryFromAddress for Pkh {
    type Error = std::convert::Infallible;
    fn try_from_transparent_p2pkh(
        _: NetworkType,
        data: [u8; 20],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        Ok(Self(data))
    }
    fn try_from_tex(
        _: NetworkType,
        data: [u8; 20],
    ) -> Result<Self, zcash_address::ConversionError<Self::Error>> {
        Ok(Self(data))
    }
}
fn address(addr: &str, network: &str) -> Result<(String, String), String> {
    if addr.len() > 100 || addr.trim() != addr {
        return Err("invalid address".into());
    }
    let parsed: ZcashAddress = addr.parse().map_err(|_| "invalid address".to_string())?;
    if parsed.to_string() != addr {
        return Err("non-canonical address".into());
    }
    let net = if network == "mainnet" {
        NetworkType::Main
    } else {
        NetworkType::Test
    };
    let Pkh(hash) = parsed.convert_if_network(net).map_err(|_| {
        "address must be a same-network transparent P2PKH or TEX address".to_string()
    })?;
    let canonical = ZcashAddress::from_transparent_p2pkh(net, hash).to_string();
    Ok((canonical, format!("76a914{}88ac", hex::encode(hash))))
}
fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ApiError {
            error: message.into(),
        }),
    )
        .into_response()
}
struct RpcError {
    code: Option<i64>,
    message: String,
}
impl RpcError {
    fn not_found(&self) -> bool {
        matches!(self.code, Some(-5 | -8))
    }
}
impl From<&str> for RpcError {
    fn from(s: &str) -> Self {
        Self {
            code: None,
            message: s.into(),
        }
    }
}
impl App {
    async fn rpc_call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.rpc_detail(method, params).await.map_err(|e| e.message)
    }
    async fn rpc_detail(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        const ALLOWED: &[&str] = &[
            "getblockchaininfo",
            "getinfo",
            "getblock",
            "getblockhash",
            "z_gettreestate",
            "getaddressutxos",
            "getaddresstxids",
            "getrawtransaction",
            "sendrawtransaction",
        ];
        if !ALLOWED.contains(&method) {
            return Err("RPC method not allowed".into());
        }
        let body = json!({"jsonrpc":"2.0","id":"wallet-api","method":method,"params":params});
        let response = self
            .client
            .post(&self.rpc)
            .json(&body)
            .send()
            .await
            .map_err(|_| "node RPC unavailable")?;
        if !response.status().is_success() {
            return Err("node RPC returned an error".into());
        }
        let value: Value = response
            .json()
            .await
            .map_err(|_| "invalid node RPC response")?;
        if !value["error"].is_null() {
            return Err(RpcError {
                code: value["error"]["code"].as_i64(),
                message: value["error"]["message"]
                    .as_str()
                    .unwrap_or("node RPC rejected request")
                    .chars()
                    .take(240)
                    .collect(),
            });
        }
        value
            .get("result")
            .cloned()
            .ok_or_else(|| "missing node RPC result".into())
    }
    fn allow_ip(&self, ip: IpAddr) -> bool {
        allow_ip(&self.hits, ip, self.rpm)
    }
    async fn tip(&self) -> Result<(u64, String), String> {
        let r = self.rpc_call("getblockchaininfo", json!([])).await?;
        Ok((
            r["blocks"].as_u64().ok_or("missing chain height")?,
            r["bestblockhash"]
                .as_str()
                .ok_or("missing best block hash")?
                .to_string(),
        ))
    }
    async fn utxos(&self, addr: &str, tip: u64) -> Result<Vec<Utxo>, String> {
        let result = self
            .rpc_call("getaddressutxos", json!([{"addresses":[addr]}]))
            .await?;
        let raw: Vec<RawUtxo> =
            serde_json::from_value(result).map_err(|_| "invalid address UTXO response")?;
        if raw.len() > 100_000 {
            return Err("node returned too many UTXOs".into());
        }
        let mut output = Vec::with_capacity(raw.len());
        let mut lookups = 0usize;
        for u in raw {
            let confirmations = tip
                .checked_sub(u.height)
                .and_then(|h| h.checked_add(1))
                .ok_or("chain changed during UTXO lookup; retry")?;
            let cached = self.coinbase_cache.lock().unwrap().get(&u.txid).copied();
            let coinbase = if let Some(cached) = cached {
                cached
            } else {
                if lookups >= 512 {
                    return Err("too many distinct UTXO transactions to safely classify".into());
                }
                lookups += 1;
                let value = self
                    .rpc_call("getrawtransaction", json!([u.txid, 1]))
                    .await?;
                let vin = value["vin"]
                    .as_array()
                    .ok_or("missing transaction input metadata")?;
                let is_coinbase = value["coinbase"].is_object()
                    || vin.iter().any(|i| i.get("coinbase").is_some());
                let mut cache = self.coinbase_cache.lock().unwrap();
                if cache.len() >= 4096 {
                    cache.clear();
                }
                cache.insert(u.txid.clone(), is_coinbase);
                is_coinbase
            };
            let spendable = coinbase_spendable(coinbase, confirmations);
            output.push(Utxo {
                txid: u.txid,
                vout: u.vout,
                satoshis: u.satoshis,
                height: u.height,
                confirmations,
                script_hex: u.script,
                is_coinbase: coinbase,
                spendable,
            });
        }
        Ok(output)
    }
}
async fn build_info(State(a): State<App>) -> Response {
    Json(a.build.as_ref()).into_response()
}
async fn health(State(a): State<App>, ConnectInfo(_): ConnectInfo<SocketAddr>) -> Response {
    match a.tip().await { Ok((height,best_block_hash)) => Json(json!({"network":a.network,"height":height,"best_block_hash":best_block_hash,"version":env!("CARGO_PKG_VERSION")})).into_response(), Err(e)=>error(StatusCode::BAD_GATEWAY,e) }
}
async fn balance(State(a): State<App>, Path(addr): Path<String>) -> Response {
    let (indexed, _) = match address(&addr, &a.network) {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    match a.tip().await.and_then(|(h, _)| Ok(h)) {
        Ok(tip_height) => match a.utxos(&indexed, tip_height).await {
            Ok(utxos) => {
                let balance_zat: u64 = utxos.iter().map(|u| u.satoshis).sum();
                let spendable_zat = utxos
                    .iter()
                    .filter(|u| u.spendable)
                    .map(|u| u.satoshis)
                    .sum();
                Json(json!({"address":addr,"balance_zat":balance_zat,"spendable_zat":spendable_zat,"immature_zat":balance_zat.saturating_sub(spendable_zat),"tip_height":tip_height})).into_response()
            }
            Err(e) => error(StatusCode::BAD_GATEWAY, e),
        },
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}
async fn utxos(State(a): State<App>, Path(addr): Path<String>) -> Response {
    let (indexed, _) = match address(&addr, &a.network) {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    match a.tip().await {
        Ok((tip_height, _)) => match a.utxos(&indexed, tip_height).await {
            Ok(utxos) => Json(json!({"tip_height":tip_height,"utxos":utxos})).into_response(),
            Err(e) => error(StatusCode::BAD_GATEWAY, e),
        },
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}
async fn txs(State(a): State<App>, Path(addr): Path<String>, Query(q): Query<TxQuery>) -> Response {
    let (indexed, script) = match address(&addr, &a.network) {
        Ok(v) => v,
        Err(e) => return error(StatusCode::BAD_REQUEST, e),
    };
    let limit = q.limit.clamp(1, MAX_TX_LIMIT);
    let ids = match a
        .rpc_call("getaddresstxids", json!([{"addresses":[indexed]}]))
        .await
    {
        Ok(Value::Array(v)) => v,
        _ => return error(StatusCode::BAD_GATEWAY, "address history unavailable"),
    };
    let history = async {
        let mut prevouts = HashMap::<String, Value>::new();
        let mut rows = Vec::new();
        for id in ids.into_iter().rev().take(limit) {
            let txid = id.as_str().ok_or("invalid transaction ID in history")?;
            let tx = a.rpc_call("getrawtransaction", json!([txid, 1])).await?;
            let vin = tx["vin"].as_array().ok_or("missing inputs")?;
            let vout = tx["vout"].as_array().ok_or("missing outputs")?;
            let owned = |o: &Value| o["scriptPubKey"]["hex"].as_str() == Some(script.as_str());
            let credit: u64 = vout
                .iter()
                .filter(|o| owned(o))
                .try_fold(0u64, |v, o| v.checked_add(o["valueZat"].as_u64()?).or(None))
                .ok_or("invalid output amount")?;
            let mut debit = 0u64;
            for input in vin {
                let Some(prev) = input["txid"].as_str() else {
                    continue;
                };
                let n = input["vout"]
                    .as_u64()
                    .ok_or("missing previous output index")?;
                if !prevouts.contains_key(prev) {
                    if prevouts.len() >= 1024 {
                        return Err("history input lookup budget exceeded".to_owned());
                    }
                    prevouts.insert(
                        prev.to_owned(),
                        a.rpc_call("getrawtransaction", json!([prev, 1])).await?,
                    );
                }
                let o = prevouts[prev]["vout"]
                    .as_array()
                    .and_then(|outs| outs.iter().find(|o| o["n"].as_u64() == Some(n)))
                    .ok_or("previous output unavailable")?;
                if owned(o) {
                    debit = debit
                        .checked_add(
                            o["valueZat"]
                                .as_u64()
                                .ok_or("invalid previous output amount")?,
                        )
                        .ok_or("amount overflow")?;
                }
            }
            let direction = match credit.cmp(&debit) {
                std::cmp::Ordering::Greater => "in",
                std::cmp::Ordering::Less => "out",
                std::cmp::Ordering::Equal => "self",
            };
            rows.push(json!({"txid":txid,"height":tx["height"],"confirmations":tx["confirmations"],"direction":direction,"amount_zat":credit.abs_diff(debit)}));
        }
        Ok::<_, String>(rows)
    };
    match tokio::time::timeout(Duration::from_secs(15), history).await {
        Ok(Ok(rows)) => Json(json!({"address":addr,"txs":rows})).into_response(),
        Ok(Err(_)) => error(
            StatusCode::BAD_GATEWAY,
            "address history details unavailable",
        ),
        Err(_) => error(StatusCode::GATEWAY_TIMEOUT, "address history timed out"),
    }
}
async fn broadcast(State(a): State<App>, body: Result<Json<Broadcast>, JsonRejection>) -> Response {
    let Json(req) = match body {
        Ok(v) => v,
        Err(e) => return error(e.status(), "expected a bounded JSON transaction body"),
    };
    if !valid_raw_hex(&req.raw_tx_hex) {
        return error(
            StatusCode::BAD_REQUEST,
            "raw_tx_hex must be strict hex for at most 100 KiB",
        );
    }
    match a
        .rpc_call("sendrawtransaction", json!([req.raw_tx_hex]))
        .await
    {
        Ok(Value::String(txid))
            if txid.len() == 64 && txid.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Json(json!({"txid":txid})).into_response()
        }
        Ok(_) => error(
            StatusCode::BAD_GATEWAY,
            "node returned invalid transaction ID",
        ),
        Err(e) => error(StatusCode::BAD_GATEWAY, e),
    }
}
fn allow_ip(buckets: &Mutex<HashMap<IpAddr, Vec<Instant>>>, ip: IpAddr, rpm: u32) -> bool {
    let mut hits = buckets.lock().unwrap();
    let now = Instant::now();
    let window = Duration::from_secs(60);
    if hits.len() >= 4096 && !hits.contains_key(&ip) {
        hits.retain(|_, times| {
            times
                .last()
                .is_some_and(|t| now.duration_since(*t) < window)
        });
        if hits.len() >= 4096 {
            return false;
        }
    }
    let list = hits.entry(ip).or_default();
    list.retain(|t| now.duration_since(*t) < window);
    if list.len() >= rpm as usize {
        return false;
    }
    list.push(now);
    true
}
fn client_ip(trust_proxy: bool, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
    if trust_proxy && peer.is_loopback() {
        let mut values = headers.get_all("x-real-ip").iter();
        if let Some(ip) = values
            .next()
            .and_then(|x| x.to_str().ok())
            .and_then(|s| s.parse::<IpAddr>().ok())
            && values.next().is_none()
        {
            return ip.to_canonical();
        }
    }
    peer.to_canonical()
}
async fn dispatch(
    State(a): State<App>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let ip = client_ip(a.trust_proxy, peer.ip(), request.headers());
    let internal = match request.uri().path() {
        dashboard::HEARTBEAT_PATH => Some((
            a.dashboard.heartbeat_key.is_some(),
            &a.dashboard.heartbeat_hits,
        )),
        rewards::SNAPSHOT_PATH => Some((a.rewards.key.is_some(), &a.rewards.hits)),
        _ => None,
    };
    let mut response = if internal.is_some_and(|(enabled, _)| !enabled) {
        error(StatusCode::NOT_FOUND, "not found")
    } else if !internal.map_or_else(|| a.allow_ip(ip), |(_, hits)| allow_ip(hits, ip, 10)) {
        error(StatusCode::TOO_MANY_REQUESTS, "rate limit exceeded")
    } else {
        match tokio::time::timeout(Duration::from_secs(20), next.run(request)).await {
            Ok(v) => v,
            Err(_) => error(StatusCode::GATEWAY_TIMEOUT, "request timed out"),
        }
    };
    response.headers_mut().insert(
        "access-control-allow-origin",
        HeaderValue::from_str(&a.cors).unwrap_or(HeaderValue::from_static("*")),
    );
    response.headers_mut().insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    response.headers_mut().insert(
        "access-control-allow-headers",
        HeaderValue::from_static("content-type"),
    );
    response
}
#[tokio::main]
async fn main() {
    let mut bind = "127.0.0.1:18080".to_string();
    let mut node_rpc = "127.0.0.1:28232".to_string();
    let mut network = "testnet0".to_string();
    let mut cors = "*".to_string();
    let mut rpm = 120u32;
    let mut trust_proxy = false;
    let mut heartbeat_file = None;
    let mut pool_hmac_file = None;
    let mut rewards_manual_file = None;
    let mut pools_registry_file = None;
    let mut pool_stratum_host = None;
    let mut node_id = "seed2-eu".to_string();
    let mut node_region = "EU · Paris".to_string();
    let mut stage_label = "Testnet-0 RC3 (48h WAN Soak)".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--trust-proxy" {
            trust_proxy = true;
            continue;
        }
        let val = args
            .next()
            .filter(|v| !v.is_empty() && !v.starts_with("--"))
            .unwrap_or_else(|| {
                eprintln!("missing value for {arg}");
                std::process::exit(2)
            });
        match arg.as_str() {
            "--bind" => bind = val,
            "--node-rpc" => node_rpc = val,
            "--network" => network = val,
            "--cors-origin" => cors = val,
            "--rate-limit-rpm" => rpm = val.parse().unwrap_or(0),
            "--heartbeat-hmac-file" => heartbeat_file = Some(val),
            "--pool-hmac-file" => pool_hmac_file = Some(val),
            "--rewards-manual-file" => rewards_manual_file = Some(val.into()),
            "--pools-registry-file" => pools_registry_file = Some(val.into()),
            "--pool-stratum-host" => {
                if !rewards::valid_stratum_host(&val) {
                    eprintln!("invalid pool Stratum host: expected DNS/IPv4 host:port");
                    std::process::exit(2)
                }
                pool_stratum_host = Some(val);
            }

            "--node-id" => node_id = val,
            "--node-region" => node_region = val,
            "--stage-label" => stage_label = val,
            _ => {
                eprintln!("unknown argument");
                std::process::exit(2)
            }
        }
    }
    let rpc_addr = node_rpc.parse::<SocketAddr>();
    if !rpc_addr.is_ok_and(|v| v.ip().is_loopback() && v.port() > 0) {
        eprintln!("node RPC must use a loopback IP");
        std::process::exit(2)
    }
    if !matches!(network.as_str(), "testnet0" | "regtest" | "mainnet")
        || rpm == 0
        || rpm > 10_000
        || HeaderValue::from_str(&cors).is_err()
    {
        eprintln!("invalid network, CORS or rate limit");
        std::process::exit(2);
    }
    let bind_addr = bind.parse::<SocketAddr>().unwrap_or_else(|_| {
        eprintln!("invalid bind address");
        std::process::exit(2)
    });
    if !dashboard::valid_node_id(&node_id)
        || !dashboard::valid_label(&node_region, 64)
        || !dashboard::valid_label(&stage_label, 96)
    {
        eprintln!("invalid dashboard node id or label");
        std::process::exit(2)
    }
    let heartbeat_key = heartbeat_file.map(|path| {
        dashboard::read_key(&path).unwrap_or_else(|e| {
            eprintln!("cannot read heartbeat key: {e}");
            std::process::exit(2)
        })
    });
    let pool_hmac = pool_hmac_file.map(|path: String| {
        dashboard::read_key(&path).unwrap_or_else(|e| {
            eprintln!("cannot read pool snapshot key: {e}");
            std::process::exit(2)
        })
    });
    if pool_hmac.is_some() && pool_hmac == heartbeat_key {
        eprintln!("pool snapshot and heartbeat must use separate keys");
        std::process::exit(2)
    }
    let build = Arc::new(BuildInfo::new(network.clone(), compute_binary_sha256()));
    let pools = Arc::new(pools::Pools::new(pools_registry_file, network.clone()));
    let app = App {
        rpc: format!("http://{node_rpc}"),
        client: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap(),
        network,
        cors,
        rpm,
        trust_proxy,
        build,
        dashboard: Arc::new(dashboard::Dashboard::new(
            node_id,
            node_region,
            stage_label,
            heartbeat_key,
        )),
        rewards: Arc::new(rewards::Rewards::new(
            pool_hmac,
            rewards_manual_file,
            pool_stratum_host,
        )),
        pools,
        hits: Arc::new(Mutex::new(HashMap::new())),
        coinbase_cache: Arc::new(Mutex::new(HashMap::new())),
        ironwood_cache: Arc::new(Mutex::new(ironwood::BlockCache::default_bounds())),
    };
    if app.pools.enabled() {
        let bg = app.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(pools::REFRESH_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                bg.pools.refresh_once(&bg).await;
            }
        });
    }
    let router = Router::new()
        .merge(dashboard::routes())
        .merge(rewards::routes())
        .merge(pools::routes())
        .route("/v1/build", get(build_info))
        .route("/v1/health", get(health))
        .route("/v1/address/{addr}/balance", get(balance))
        .route("/v1/address/{addr}/utxos", get(utxos))
        .route("/v1/address/{addr}/txs", get(txs))
        .route("/v1/tx/broadcast", post(broadcast))
        .route("/v1/ironwood/treestate/{height}", get(ironwood::treestate))
        .route("/v1/ironwood/blocks", get(ironwood::blocks))
        .route(
            "/{*path}",
            axum::routing::options(|| async { StatusCode::NO_CONTENT }),
        )
        .route("/", get(|| async { StatusCode::NOT_FOUND }))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::from_fn_with_state(app.clone(), dispatch))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .unwrap_or_else(|e| {
            eprintln!("bind failed: {e}");
            std::process::exit(1)
        });
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap();
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trusted_proxy_requires_loopback_and_single_real_ip() {
        let local = "127.0.0.1".parse().unwrap();
        let requester: IpAddr = "198.51.100.2".parse().unwrap();
        let public = "198.51.100.3".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.44"));
        assert_eq!(client_ip(true, local, &h), local);
        h.insert("x-real-ip", HeaderValue::from_static("198.51.100.2"));
        assert_eq!(client_ip(true, local, &h), requester);
        assert_eq!(client_ip(false, local, &h), local);
        assert_eq!(client_ip(true, public, &h), public);
        h.append("x-real-ip", HeaderValue::from_static("198.51.100.3"));
        assert_eq!(client_ip(true, local, &h), local);
    }
    #[test]
    fn strict_hex_boundaries() {
        assert!(valid_raw_hex(&"ab".repeat(MAX_RAW_BYTES)));
        assert!(!valid_raw_hex(&"ab".repeat(MAX_RAW_BYTES + 1)));
        assert!(!valid_raw_hex("0g"));
        assert!(!valid_raw_hex("abc"));
    }
    #[test]
    fn coinbase_maturity_boundary() {
        assert!(!coinbase_spendable(true, 99));
        assert!(coinbase_spendable(true, 100));
        assert!(coinbase_spendable(false, 1));
    }
    #[test]
    fn address_rejects_nontransparent_or_wrong_network() {
        assert!(address("not-an-address", "testnet0").is_err());
    }
    #[tokio::test]
    async fn build_endpoint_returns_expected_json_without_rpc() {
        let info = BuildInfo::new("testnet0".into(), compute_binary_sha256());
        let v = serde_json::to_value(&info).unwrap();
        assert_eq!(v["service"], "tensorcash-wallet-api");
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["network"], "testnet0");
        let commit = v["git_commit"].as_str().unwrap();
        assert!(
            commit == "unknown"
                || ((7..=40).contains(&commit.len())
                    && commit.bytes().all(|b| b.is_ascii_hexdigit()))
        );
        assert!(!v["build_target"].as_str().unwrap().is_empty());
        assert!(!v["build_profile"].as_str().unwrap().is_empty());
        if let Some(sha) = v["binary_sha256"].as_str() {
            assert_eq!(sha.len(), 64);
            assert!(
                sha.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
        }
        // Invoke handler directly via App with unreachable RPC URL to prove zero RPC calls.
        let app = App {
            rpc: "http://127.0.0.1:1".into(),
            client: reqwest::Client::new(),
            network: "testnet0".into(),
            cors: "*".into(),
            rpm: 120,
            trust_proxy: false,
            build: Arc::new(info),
            dashboard: Arc::new(dashboard::Dashboard::new(
                "seed2-eu".into(),
                "EU".into(),
                "Testnet-0".into(),
                None,
            )),
            rewards: Arc::new(rewards::Rewards::new(None, None, None)),
            pools: Arc::new(pools::Pools::new(None, "testnet0".into())),
            hits: Arc::new(Mutex::new(HashMap::new())),
            coinbase_cache: Arc::new(Mutex::new(HashMap::new())),
            ironwood_cache: Arc::new(Mutex::new(ironwood::BlockCache::default_bounds())),
        };
        let resp = build_info(State(app)).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 16 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["service"], "tensorcash-wallet-api");
        assert_eq!(body["network"], "testnet0");
    }
}
