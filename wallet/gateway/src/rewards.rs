//! Public Testnet-0 reward estimates, isolated from seed heartbeats and node RPC.
use super::*;
use axum::{body::Bytes, extract::DefaultBodyLimit};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    collections::HashSet,
    fs::{File, Metadata},
    io::Read,
    path::{Path as FsPath, PathBuf},
    sync::RwLock,
    time::{SystemTime, UNIX_EPOCH},
};

pub const SNAPSHOT_PATH: &str = "/v1/internal/pool-snapshot";
const BODY_MAX: usize = 128 * 1024;
const MANUAL_MAX: usize = 64 * 1024;
const MAX_ROWS: usize = 500;
const COIN: u64 = 100_000_000;
const TRACK_A_TNC: u64 = 13_250;
const TRACK_A_CAP_TNC: u64 = 1_325;
const BUDGET: u64 = TRACK_A_TNC * COIN;
const CAP: u64 = TRACK_A_CAP_TNC * COIN;
const POOL_SLOTS: usize = 3;
const POOL_REWARD_TNC: u64 = 1_000;
const TRACK_B_TNC: u64 = 7_750;
const TRACK_C_TNC: u64 = 4_000;
const PROGRAM_TNC: u64 = TRACK_A_TNC + TRACK_B_TNC + TRACK_C_TNC;
const TTL: Duration = Duration::from_secs(5);

pub fn routes() -> Router<App> {
    Router::new()
        .route(
            SNAPSHOT_PATH,
            post(receive).layer(DefaultBodyLimit::max(BODY_MAX)),
        )
        .route("/v1/rewards/leaderboard", get(leaderboard))
}
fn wall_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn is_lower_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn decimal(s: &str) -> Option<u128> {
    if s.is_empty()
        || s.len() > 39
        || (s.len() > 1 && s.starts_with('0'))
        || !s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    s.parse().ok()
}
fn tm(s: &str) -> bool {
    s.len() == 35
        && s.starts_with("tm")
        && address(s, "testnet0").is_ok_and(|(canonical, _)| canonical == s)
}
// Limit the public field to a single literal host:port. In particular it may
// never inject options or shell metacharacters into the copied miner command.
pub fn valid_stratum_host(s: &str) -> bool {
    if s.len() > 259 {
        return false;
    }
    let Some((host, port)) = s.rsplit_once(':') else {
        return false;
    };
    if port.is_empty()
        || !port.bytes().all(|b| b.is_ascii_digit())
        || !port.parse::<u16>().is_ok_and(|p| p != 0)
    {
        return false;
    }
    host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}
fn valid_speed(x: f64) -> bool {
    (0.0..=u128::MAX as f64).contains(&x)
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PoolKpi {
    active_workers: u32,
    est_nonces_per_s: f64,
    share_diff: String,
    blocks_mainchain: u64,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RewardRow {
    address: String,
    work: String,
    shares: u64,
    blocks_found: u64,
    active_workers: u32,
    est_nonces_per_s_15m: f64,
    last_share_ts: u64,
    est_tnc_zat: u64,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TrackA {
    window_start_utc: u64,
    window_end_utc: u64,
    total_non_team_work: String,
    excluded_addresses_count: u32,
    excluded_work: String,
    allocated_tnc_zat: u64,
    unallocated_tnc_zat: u64,
    snapshot_sha256: String,
    qualified_count: u32,
    rows: Vec<RewardRow>,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolSnapshot {
    ts_utc: u64,
    pool: PoolKpi,
    track_a: TrackA,
}
impl PoolSnapshot {
    fn valid(&self) -> bool {
        let a = &self.track_a;
        let Some(total) = decimal(&a.total_non_team_work) else {
            return false;
        };
        let min_work = total.div_ceil(2000);
        if a.rows.len() > MAX_ROWS
            || a.rows.len() > a.qualified_count as usize
            || a.qualified_count > 2000
            || (a.rows.is_empty() && a.qualified_count != 0)
            || a.window_start_utc > a.window_end_utc
            || (total == 0 && a.qualified_count > 0)
            || a.allocated_tnc_zat != u64::from(a.qualified_count).saturating_mul(CAP).min(BUDGET)
            || a.allocated_tnc_zat.checked_add(a.unallocated_tnc_zat) != Some(BUDGET)
            || decimal(&a.excluded_work).is_none()
            || !is_lower_hex(&a.snapshot_sha256, 64)
            || !decimal(&self.pool.share_diff).is_some_and(|v| v > 0)
            || !valid_speed(self.pool.est_nonces_per_s)
        {
            return false;
        }
        let mut seen = HashSet::with_capacity(a.rows.len());
        let (mut paid, mut listed_work) = (0u64, 0u128);
        let mut prev: Option<(u128, &str)> = None;
        for r in &a.rows {
            let Some(work) = decimal(&r.work) else {
                return false;
            };
            if !tm(&r.address)
                || !seen.insert(r.address.as_str())
                || work == 0
                || work < min_work
                || work > total
                || r.shares == 0
                || u64::from(r.active_workers) > r.shares
                || !valid_speed(r.est_nonces_per_s_15m)
                || !(a.window_start_utc..=a.window_end_utc.min(self.ts_utc))
                    .contains(&r.last_share_ts)
                || r.est_tnc_zat > CAP
                || prev
                    .is_some_and(|(w, addr)| w < work || (w == work && addr >= r.address.as_str()))
            {
                return false;
            }
            let Some(sum) = listed_work.checked_add(work) else {
                return false;
            };
            listed_work = sum;
            paid += r.est_tnc_zat;
            prev = Some((work, &r.address));
        }
        listed_work <= total
            && paid <= a.allocated_tnc_zat
            && (a.rows.len() != a.qualified_count as usize || paid == a.allocated_tnc_zat)
    }
}
#[derive(Debug, PartialEq, Eq)]
enum Rejected {
    Authentication,
    Timestamp,
    Payload,
}
fn authenticate(
    key: &[u8; 32],
    signature: &str,
    body: &[u8],
    now: u64,
) -> Result<PoolSnapshot, Rejected> {
    if !is_lower_hex(signature, 64) {
        return Err(Rejected::Authentication);
    }
    let mut sig = [0u8; 32];
    hex::decode_to_slice(signature, &mut sig).map_err(|_| Rejected::Authentication)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Rejected::Authentication)?;
    mac.update(body);
    mac.verify_slice(&sig)
        .map_err(|_| Rejected::Authentication)?;
    if body.len() > BODY_MAX {
        return Err(Rejected::Payload);
    }
    let snapshot: PoolSnapshot = serde_json::from_slice(body).map_err(|_| Rejected::Payload)?;
    if now.abs_diff(snapshot.ts_utc) > 60 {
        return Err(Rejected::Timestamp);
    }
    if !snapshot.valid() {
        return Err(Rejected::Payload);
    }
    Ok(snapshot)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualEntry {
    address: String,
    label: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualBug {
    address: String,
    label: String,
    reward_tnc: u64,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Manual {
    gpu: Vec<ManualEntry>,
    nodes: Vec<ManualEntry>,
    pools: Vec<ManualEntry>,
    wallet_e2e: Vec<ManualEntry>,
    bug_bounty: Vec<ManualBug>,
}
fn manual_label(s: &str) -> bool {
    dashboard::valid_label(s, 160)
}
impl Manual {
    fn valid(&self) -> bool {
        let categories = [
            (&self.gpu, 15),
            (&self.nodes, 10),
            (&self.pools, POOL_SLOTS),
            (&self.wallet_e2e, 20),
        ];
        categories.iter().all(|(rows, cap)| {
            rows.len() <= *cap
                && rows
                    .iter()
                    .all(|x| tm(&x.address) && manual_label(&x.label))
        }) && self.bug_bounty.len() <= 15
            && self.bug_bounty.iter().all(|x| {
                tm(&x.address) && manual_label(&x.label) && (200..=1500).contains(&x.reward_tnc)
            })
            && self.bug_bounty.iter().map(|x| x.reward_tnc).sum::<u64>() <= 3000
    }
    fn tracks(&self) -> (Value, Value) {
        let slots = |id: &str, label: &str, used: usize, capacity: usize, reward: u64| json!({"id":id,"label":label,"used":used,"capacity":capacity,"remaining":capacity-used,"reward_tnc":reward});
        let mut b = Vec::new();
        let mut c = Vec::new();
        for (category, entries, reward) in [
            ("gpu", &self.gpu, 150),
            ("nodes", &self.nodes, 250),
            ("pools", &self.pools, POOL_REWARD_TNC),
            ("wallet_e2e", &self.wallet_e2e, 50),
        ] {
            let dest = if category == "wallet_e2e" {
                &mut c
            } else {
                &mut b
            };
            dest.extend(entries.iter().map(|x| json!({"category":category,"address":x.address,"label":x.label,"reward_tnc":reward})));
        }
        c.extend(self.bug_bounty.iter().map(|x|json!({"category":"bug_bounty","address":x.address,"label":x.label,"reward_tnc":x.reward_tnc})));
        (
            json!({"budget_tnc":TRACK_B_TNC,"slots":[slots("gpu","GPU models",self.gpu.len(),15,150),slots("nodes","48h nodes",self.nodes.len(),10,250),slots("pools","Third-party pools",self.pools.len(),POOL_SLOTS,POOL_REWARD_TNC)],"entries":b}),
            json!({"budget_tnc":TRACK_C_TNC,"slots":[slots("wallet_e2e","Wallet Ironwood E2E",self.wallet_e2e.len(),20,50)],"entries":c,
                "bug_bounty_remaining_tnc":3000-self.bug_bounty.iter().map(|x|x.reward_tnc).sum::<u64>()}),
        )
    }
}
#[derive(Default)]
struct ManualCache {
    stamp: Option<(SystemTime, u64)>,
    data: Manual,
}
impl ManualCache {
    fn refresh(&mut self, path: Option<&FsPath>) {
        let Some(path) = path else { return };
        let Some(meta) = path
            .metadata()
            .ok()
            .filter(|m| m.is_file() && m.len() <= MANUAL_MAX as u64)
        else {
            *self = Self::default();
            return;
        };
        let stamp = Self::stamp(&meta);
        if stamp.is_some() && stamp == self.stamp {
            return;
        }
        self.data = Self::read(path).filter(Manual::valid).unwrap_or_default();
        self.stamp = stamp;
    }
    fn stamp(meta: &Metadata) -> Option<(SystemTime, u64)> {
        Some((meta.modified().ok()?, meta.len()))
    }
    fn read(path: &FsPath) -> Option<Manual> {
        let mut buf = Vec::new();
        let f = File::open(path).ok()?;
        if !f.metadata().ok()?.is_file() {
            return None;
        }
        f.take((MANUAL_MAX + 1) as u64).read_to_end(&mut buf).ok()?;
        if buf.len() > MANUAL_MAX {
            return None;
        }
        serde_json::from_slice(&buf).ok()
    }
}

struct Received {
    snapshot: PoolSnapshot,
    at: Instant,
    initial_age: u64,
}
struct ViewCache {
    at: Instant,
    body: Arc<Value>,
}
pub struct Rewards {
    pub key: Option<[u8; 32]>,
    pub hits: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    manual_path: Option<PathBuf>,
    stratum_host: Option<String>,
    last: RwLock<Option<Received>>,
    manual: Mutex<ManualCache>,
    view: Mutex<Option<ViewCache>>,
}
impl Rewards {
    pub fn new(
        key: Option<[u8; 32]>,
        manual_path: Option<PathBuf>,
        stratum_host: Option<String>,
    ) -> Self {
        Self {
            key,
            hits: Mutex::default(),
            manual_path,
            stratum_host,
            last: RwLock::default(),
            manual: Mutex::default(),
            view: Mutex::default(),
        }
    }
    fn accept(&self, snapshot: PoolSnapshot, now: u64) -> bool {
        let mut last = self.last.write().unwrap();
        if last
            .as_ref()
            .is_some_and(|r| r.snapshot.ts_utc >= snapshot.ts_utc)
        {
            return false;
        }
        *last = Some(Received {
            initial_age: now.saturating_sub(snapshot.ts_utc),
            at: Instant::now(),
            snapshot,
        });
        true
    }
    fn render(&self) -> Arc<Value> {
        let mut cache = self.view.lock().unwrap();
        if let Some(c) = cache.as_ref().filter(|c| c.at.elapsed() < TTL) {
            return c.body.clone();
        }
        let (b, c) = {
            let mut m = self.manual.lock().unwrap();
            m.refresh(self.manual_path.as_deref());
            m.data.tracks()
        };
        let last = self.last.read().unwrap();
        let age = last.as_ref().map(|r| {
            r.initial_age
                .saturating_add(r.at.elapsed().as_secs())
                .max(wall_now().saturating_sub(r.snapshot.ts_utc))
        });
        let status = pool_status(age);
        let kpi = last
            .as_ref()
            .filter(|_| status != "offline")
            .map(|r| &r.snapshot.pool);
        let mut a=last.as_ref().map_or_else(|| json!({"window_start_utc":null,"window_end_utc":null,"total_non_team_work":"0",
            "excluded_addresses_count":0,"excluded_work":"0","allocated_tnc_zat":0,"unallocated_tnc_zat":BUDGET,
            "snapshot_sha256":null,"qualified_count":0,"rows":[]}),|r|json!(r.snapshot.track_a));
        a["budget_tnc"] = json!(TRACK_A_TNC);
        a["cap_tnc"] = json!(TRACK_A_CAP_TNC);
        let body = Arc::new(
            json!({"program":{"total_tnc":PROGRAM_TNC,"dev_fund_year_one_percent":1.61,"premine_percent":0,
            "tranche_days":[30,60,90,120],"tranche_percent":25,"team_hardware_excluded":true},
            "pool":{"status":status,"age_sec":age,"stratum_host":self.stratum_host,
                "active_workers":kpi.map(|k|k.active_workers),"est_nonces_per_s":kpi.map(|k|k.est_nonces_per_s),
                "share_diff":kpi.map(|k|&k.share_diff),"blocks_mainchain":kpi.map(|k|k.blocks_mainchain)},
            "track_a":a,"track_b":b,"track_c":c}),
        );
        *cache = Some(ViewCache {
            at: Instant::now(),
            body: body.clone(),
        });
        body
    }
}
fn pool_status(age: Option<u64>) -> &'static str {
    match age {
        Some(0..=120) => "online",
        Some(121..=300) => "stale",
        _ => "offline",
    }
}
async fn receive(State(a): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(key) = a.rewards.key.as_ref() else {
        return error(StatusCode::NOT_FOUND, "not found");
    };
    let mut sigs = headers.get_all("x-tc-signature").iter();
    let signature = sigs
        .next()
        .and_then(|h| h.to_str().ok())
        .filter(|_| sigs.next().is_none())
        .unwrap_or("");
    let now = wall_now();
    match authenticate(key, signature, &body, now) {
        Ok(s) => {
            if a.rewards.accept(s, now) {
                Json(json!({"ok":true})).into_response()
            } else {
                error(StatusCode::CONFLICT, "out-of-order pool snapshot")
            }
        }
        Err(Rejected::Authentication | Rejected::Timestamp) => {
            error(StatusCode::UNAUTHORIZED, "invalid snapshot authentication")
        }
        Err(Rejected::Payload) => error(StatusCode::BAD_REQUEST, "invalid pool snapshot"),
    }
}
async fn leaderboard(State(a): State<App>) -> Response {
    // Only the first request per TTL can refresh the configured local file.
    match tokio::task::spawn_blocking(move || a.rewards.render()).await {
        Ok(body) => Json(body).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "leaderboard unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TM: &str = "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL";
    const KEY: [u8; 32] = [0x39; 32];
    fn fixture(ts: u64) -> Value {
        json!({"ts_utc":ts,"pool":{"active_workers":2,"est_nonces_per_s":435.0,"share_diff":"8388608","blocks_mainchain":1},
            "track_a":{"window_start_utc":0,"window_end_utc":ts+100,"total_non_team_work":"100000000000000000000",
                "excluded_addresses_count":1,"excluded_work":"1","allocated_tnc_zat":CAP,"unallocated_tnc_zat":BUDGET-CAP,
                "snapshot_sha256":"ab".repeat(32),"qualified_count":1,"rows":[{"address":TM,"work":"100000000000000000000",
                   "shares":11,"blocks_found":1,"active_workers":2,"est_nonces_per_s_15m":800.0,"last_share_ts":ts,"est_tnc_zat":CAP}]}})
    }
    fn signed(v: &Value) -> (String, Vec<u8>) {
        let body = serde_json::to_vec(v).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
        mac.update(&body);
        (hex::encode(mac.finalize().into_bytes()), body)
    }
    #[test]
    fn hmac_timestamp_and_row_bounds() {
        let (sig, body) = signed(&fixture(1000));
        assert!(authenticate(&KEY, &sig, &body, 1060).is_ok());
        assert!(authenticate(&KEY, &sig, &body, 940).is_ok());
        assert_eq!(
            authenticate(&KEY, &sig, &body, 1061).unwrap_err(),
            Rejected::Timestamp
        );
        assert_eq!(
            authenticate(&KEY, &sig, &body, 939).unwrap_err(),
            Rejected::Timestamp
        );
        assert_eq!(
            authenticate(&[0; 32], &sig, &body, 1000).unwrap_err(),
            Rejected::Authentication
        );
        let mut other = body.clone();
        other.push(b' ');
        assert_eq!(
            authenticate(&KEY, &sig, &other, 1000).unwrap_err(),
            Rejected::Authentication
        );
        let mut oversized = fixture(1000);
        oversized["track_a"]["rows"][0]["work"] = json!("1");
        oversized["track_a"]["rows"][0]["est_tnc_zat"] = json!(1);
        oversized["track_a"]["rows"] =
            Value::Array(vec![oversized["track_a"]["rows"][0].clone(); 501]);
        oversized["track_a"]["qualified_count"] = json!(501);
        let (sig, b) = signed(&oversized);
        assert!(b.len() < BODY_MAX);
        let decoded: PoolSnapshot = serde_json::from_slice(&b).unwrap();
        assert_eq!(decoded.track_a.rows.len(), 501);
        assert_eq!(
            authenticate(&KEY, &sig, &b, 1000).unwrap_err(),
            Rejected::Payload
        );
    }
    #[test]
    fn strict_snapshot_totals_numeric_and_address_schema() {
        let fixture = fixture(1000);
        for (field, v) in [
            ("work", json!("01")),
            ("work", json!("340282366920938463463374607431768211456")),
            ("work", json!(1)),
            ("work", json!("1")),
            ("last_share_ts", json!(1001)),
            ("est_tnc_zat", json!(CAP + 1)),
            ("active_workers", json!(50)),
            ("address", json!("tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiM")),
            ("address", json!("t1JtCyEyiEPbqfsbSVaaGpqnUWiEfo6pCyy")),
            ("worker", json!("private_rig")),
        ] {
            let mut bad = fixture.clone();
            bad["track_a"]["rows"][0][field] = v;
            let (sig, b) = signed(&bad);
            assert_eq!(
                authenticate(&KEY, &sig, &b, 1000).unwrap_err(),
                Rejected::Payload,
                "{field}"
            );
        }
        let mut invalid = fixture;
        invalid["track_a"]["unallocated_tnc_zat"] = json!(1);
        let (sig, b) = signed(&invalid);
        assert_eq!(
            authenticate(&KEY, &sig, &b, 1000).unwrap_err(),
            Rejected::Payload
        );
    }
    #[test]
    fn pool_freshness_and_replay_fail_closed() {
        for (age, status) in [
            (None, "offline"),
            (Some(0), "online"),
            (Some(120), "online"),
            (Some(121), "stale"),
            (Some(300), "stale"),
            (Some(301), "offline"),
        ] {
            assert_eq!(pool_status(age), status);
        }
        let rewards = Rewards::new(Some(KEY), None, None);
        let (sig, b) = signed(&fixture(wall_now()));
        let now = wall_now();
        assert!(rewards.accept(authenticate(&KEY, &sig, &b, now).unwrap(), now));
        assert!(!rewards.accept(authenticate(&KEY, &sig, &b, now).unwrap(), now));
        let view = rewards.render();
        assert_eq!(view["pool"]["status"], "online");
        assert!(Arc::ptr_eq(&view, &rewards.render()));
        let offline = Rewards::new(None, None, None).render();
        assert_eq!(offline["pool"]["status"], "offline");
        assert!(offline["pool"]["active_workers"].is_null());
        assert_eq!(offline["track_b"]["slots"][0]["remaining"], 15);
        assert_eq!(offline["track_c"]["bug_bounty_remaining_tnc"], 3000);
    }
    #[test]
    fn m32_budget_and_curated_pool_slots() {
        let view = Rewards::new(None, None, None).render();
        assert_eq!(view["program"]["total_tnc"], 25_000);
        assert_eq!(view["track_a"]["budget_tnc"], 13_250);
        assert_eq!(view["track_a"]["cap_tnc"], 1_325);
        assert_eq!(view["track_a"]["unallocated_tnc_zat"], 1_325_000_000_000u64);
        assert_eq!(view["track_b"]["budget_tnc"], 7_750);
        assert_eq!(view["track_c"]["budget_tnc"], 4_000);
        let slots = view["track_b"]["slots"].as_array().unwrap();
        assert_eq!(
            slots[2],
            json!({"id":"pools","label":"Third-party pools","used":0,"capacity":3,"remaining":3,"reward_tnc":1000})
        );
        let full: u64 = slots
            .iter()
            .map(|s| s["capacity"].as_u64().unwrap() * s["reward_tnc"].as_u64().unwrap())
            .sum();
        assert_eq!(full, 7_750);
        let mut manual = Manual::default();
        for i in 0..3 {
            manual.pools.push(ManualEntry {
                address: TM.into(),
                label: format!("Pool {i}"),
            });
        }
        assert!(manual.valid());
        assert_eq!(manual.tracks().0["entries"][2]["reward_tnc"], 1_000);
        assert_eq!(manual.tracks().0["slots"][2]["remaining"], 0);
        manual.pools.push(ManualEntry {
            address: TM.into(),
            label: "Pool 4".into(),
        });
        assert!(!manual.valid());
    }

    #[test]
    fn bounded_manual_file_refreshes_and_invalid_content_is_not_used() {
        let dir = std::env::temp_dir().join(format!(
            "tcash-manual-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let clean = Cleanup(dir);
        let path = clean.0.join("rewards-manual.json");
        let mut cache = ManualCache::default();
        cache.refresh(Some(&path));
        assert!(cache.data.gpu.is_empty());
        std::fs::write(
            &path,
            format!(r#"{{"gpu":[{{"address":"{TM}","label":"V100"}}]}}"#),
        )
        .unwrap();
        cache.refresh(Some(&path));
        assert_eq!(cache.data.gpu.len(), 1);
        assert_eq!(cache.data.tracks().0["entries"][0]["reward_tnc"], 150);
        std::fs::write(
            &path,
            format!(
                r#"{{"bug_bounty":[{{"address":"{TM}","label":"verified","reward_tnc":200}}]}}"#
            ),
        )
        .unwrap();
        cache.refresh(Some(&path));
        assert_eq!(cache.data.tracks().1["bug_bounty_remaining_tnc"], 2800);
        std::fs::write(&path, vec![b' '; MANUAL_MAX + 1]).unwrap();
        cache.refresh(Some(&path));
        assert!(cache.data.gpu.is_empty());
        assert_eq!(cache.data.tracks().1["bug_bounty_remaining_tnc"], 3000);
        std::fs::write(&path, br#"{"unknown":[]}"#).unwrap();
        cache.refresh(Some(&path));
        assert!(cache.data.bug_bounty.is_empty());
    }
    #[test]
    fn safe_literal_for_copyable_stratum_command() {
        assert!(valid_stratum_host("pool.example.test:3333"));
        assert!(valid_stratum_host("192.0.2.123:3333"));
        for s in [
            "--foo:3333",
            "pool:0",
            "foo bar:3333",
            "x;true:3333",
            "https://pool:3333",
            "x:-1",
            "invalid..host:3333",
        ] {
            assert!(!valid_stratum_host(s), "{s}");
        }
    }
}
