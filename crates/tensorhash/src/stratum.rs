//! Hardened Stratum v1 (`tensorhash-stratum/1.0`) protocol parser,
//! bounded deduplication cache, worker policy validation, and restart-safe
//! append-only share/block ledger (Milestone M1).
//!
//! Zero external crate dependencies: strictly bounded memory and allocation caps
//! designed to close all P0 pool DoS vectors before external Testnet-0 exposure.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Hard maximum incoming Stratum JSON-RPC line length in bytes (`4 KiB`).
pub const MAX_STRATUM_LINE_BYTES: usize = 4096;

/// Maximum number of JSON-RPC params accepted in one request.
pub const MAX_STRATUM_PARAMS: usize = 16;

/// Maximum length of a single parameter string.
pub const MAX_PARAM_LEN: usize = 256;

/// Maximum allowed worker name length (`[A-Za-z0-9._-]`).
pub const MAX_WORKER_NAME_LEN: usize = 96;

/// Maximum entries retained in the bounded share deduplication cache.
pub const DEFAULT_MAX_DEDUP_ENTRIES: usize = 200_000;

/// Typed JSON-RPC request identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcId {
    Null,
    Int(i64),
    Str(String),
}

impl RpcId {
    /// Render safely as a valid JSON value for responses.
    pub fn to_json_raw(&self) -> String {
        match self {
            RpcId::Null => "null".to_string(),
            RpcId::Int(v) => v.to_string(),
            RpcId::Str(s) => format!("\"{}\"", escape_json_str(s)),
        }
    }
}

/// Typed Stratum JSON-RPC request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StratumRequest {
    pub id: RpcId,
    pub method: String,
    pub params: Vec<String>,
}

/// Errors returned while reading or parsing Stratum frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StratumParseError {
    LineTooLong,
    InvalidJson(&'static str),
    MissingMethod,
    TooManyParams,
}

/// Read a single `\n`-terminated UTF-8 line strictly bounded to `max_bytes`.
///
/// Returns:
/// - `Ok(None)` on clean EOF.
/// - `Ok(Some(line))` with trailing `\r`/`\n` stripped.
/// - `Err(io::ErrorKind::InvalidData)` if the line exceeds `max_bytes` or is invalid UTF-8.
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<String>> {
    let mut buf = Vec::with_capacity(256.min(max_bytes));
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + nl_pos > max_bytes {
                reader.consume(nl_pos + 1);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stratum line exceeds max length",
                ));
            }
            buf.extend_from_slice(&available[..nl_pos]);
            reader.consume(nl_pos + 1);
            break;
        } else {
            let chunk_len = available.len();
            if buf.len() + chunk_len > max_bytes {
                reader.consume(chunk_len);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stratum line exceeds max length",
                ));
            }
            buf.extend_from_slice(available);
            reader.consume(chunk_len);
        }
    }

    while buf.last() == Some(&b'\r') {
        buf.pop();
    }
    let s = String::from_utf8(buf)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf-8 in stratum line"))?;
    Ok(Some(s))
}

/// Escape ASCII control characters, quotes, and backslashes for safe JSON string emission.
pub fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Strict worker name validation (`1..=96` chars, `[A-Za-z0-9._-]`, no leading/trailing `.`).
pub fn validate_worker_name(worker: &str) -> bool {
    if worker.is_empty() || worker.len() > MAX_WORKER_NAME_LEN {
        return false;
    }
    if worker.starts_with('.') || worker.ends_with('.') {
        return false;
    }
    worker
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// Strict public Testnet-0 payout address and optional rig name.
pub fn validate_testnet_worker(worker: &str) -> bool {
    let (addr, rig) = worker
        .split_once('.')
        .map_or((worker, None), |(a, r)| (a, Some(r)));
    if rig.is_some_and(|r| {
        r.is_empty()
            || r.len() > 32
            || !r
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    }) {
        return false;
    }
    if addr.len() != 35 || !addr.starts_with("tm") {
        return false;
    }
    // 2 version bytes + 20 HASH160 bytes + 4 checksum bytes. A nonzero first
    // digit forbids redundant leading zeros; the fixed-width decode rejects overflow.
    const ALPHABET: &[u8] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
    let mut decoded = [0u8; 26];
    for c in addr.bytes() {
        let Some(digit) = ALPHABET.iter().position(|&x| x == c) else {
            return false;
        };
        let mut carry = digit as u16;
        for b in decoded.iter_mut().rev() {
            carry += u16::from(*b) * 58;
            *b = carry as u8;
            carry >>= 8;
        }
        if carry != 0 {
            return false;
        }
    }
    decoded[..2] == [0x1d, 0x25]
        && decoded[22..] == sha256_short(&sha256_short(&decoded[..22]))[..4]
}

/// FIPS 180-4 SHA-256 for one padded block (used only at lengths 22 and 32).
/// Kept local to avoid changing the pinned dependency graph of the pool binary.
fn sha256_short(input: &[u8]) -> [u8; 32] {
    assert!(input.len() <= 55);
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut block = [0u8; 64];
    block[..input.len()].copy_from_slice(input);
    block[input.len()] = 0x80;
    block[56..].copy_from_slice(&((input.len() as u64) * 8).to_be_bytes());
    let mut w = [0u32; 64];
    for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes(bytes.try_into().unwrap());
    }
    for i in 16..64 {
        let (x, y) = (w[i - 15], w[i - 2]);
        let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        w[i] = w[i - 16]
            .wrapping_add(s0)
            .wrapping_add(w[i - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let ch = (e & f) ^ (!e & g);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t1 = h
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(K[i])
            .wrapping_add(w[i]);
        let t2 = s0.wrapping_add(maj);
        (a, b, c, d, e, f, g, h) = (t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g);
    }
    let mut out = [0u8; 32];
    for ((s, v), bytes) in state
        .iter_mut()
        .zip([a, b, c, d, e, f, g, h])
        .zip(out.chunks_exact_mut(4))
    {
        *s = s.wrapping_add(v);
        bytes.copy_from_slice(&s.to_be_bytes());
    }
    out
}

/// One bucket per accepted TCP connection. Integer credits retain fractional refill.
pub struct SubmitBucket {
    rate: u32,
    credit: u128,
    last: std::time::Instant,
}
impl SubmitBucket {
    const TOKEN: u128 = 1_000_000_000;
    const CAP: u128 = 25 * Self::TOKEN;
    pub fn new(rate: u32, now: std::time::Instant) -> Self {
        Self {
            rate,
            credit: Self::CAP,
            last: now,
        }
    }
    pub fn allow(&mut self, now: std::time::Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_nanos();
        self.last = self.last.max(now);
        self.credit = Self::CAP.min(
            self.credit
                .saturating_add(elapsed.saturating_mul(u128::from(self.rate))),
        );
        if self.credit < Self::TOKEN {
            return false;
        }
        self.credit -= Self::TOKEN;
        true
    }
}

#[cfg(test)]
mod public_pool_tests {
    use super::*;
    use std::time::{Duration, Instant};
    #[test]
    fn fips_180_4_known_vectors() {
        let hex = |x: [u8; 32]| x.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(sha256_short(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(sha256_short(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
    #[test]
    fn canonical_workers_match_public_rc3_report() {
        for addr in [
            "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiL",
            "tmQeKW1jmhF1WiTUrErNTViu2RE6DdPcd6F",
        ] {
            assert!(validate_testnet_worker(addr));
            assert!(validate_testnet_worker(&format!("{addr}.rig1")));
            for rig in [
                "",
                "rig.1",
                "rig/1",
                "rig 1",
                "rig!",
                "abcdefghijklmnopqrstuvwxyz1234567",
            ] {
                assert!(!validate_testnet_worker(&format!("{addr}.{rig}")));
            }
            assert!(!validate_testnet_worker(&format!("1{addr}")));
        }
        for invalid in [
            "tmK7E6ySKsGV5DNUyLt68DqMCnxEUaAVpiM",
            "t1JtCyEyiEPbqfsbSVaaGpqnUWiEfo6pCyy",
            "utest1example",
            "rig1",
        ] {
            assert!(!validate_testnet_worker(invalid));
        }
    }
    #[test]
    fn submit_burst_has_fractional_refill_and_is_per_connection() {
        let now = Instant::now();
        let mut a = SubmitBucket::new(10, now);
        let mut b = SubmitBucket::new(10, now);
        for _ in 0..25 {
            assert!(a.allow(now));
        }
        assert!(!a.allow(now));
        assert!(b.allow(now));
        assert!(!a.allow(now + Duration::from_millis(99)));
        assert!(a.allow(now + Duration::from_millis(100)));
        assert!(!a.allow(now + Duration::from_millis(100)));
        for _ in 0..25 {
            assert!(a.allow(now + Duration::from_secs(100)));
        }
        assert!(!a.allow(now + Duration::from_secs(100)));
    }
}

/// Constant-time byte slice equality for optional pool auth tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Strict Recursive-Descent JSON-RPC Parser (Zero External Dependencies)
// ---------------------------------------------------------------------------

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonVal {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

impl<'a> JsonCursor<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            bytes: s.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, StratumParseError> {
        if depth > 4 {
            return Err(StratumParseError::InvalidJson("nesting too deep"));
        }
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err(StratumParseError::InvalidJson("unexpected eof"));
        };
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.consume_literal(b"true", JsonVal::Bool(true)),
            b'f' => self.consume_literal(b"false", JsonVal::Bool(false)),
            b'n' => self.consume_literal(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_int(),
            _ => Err(StratumParseError::InvalidJson("unexpected token")),
        }
    }

    fn consume_literal(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, StratumParseError> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(StratumParseError::InvalidJson("invalid literal"))
        }
    }

    fn parse_string(&mut self) -> Result<String, StratumParseError> {
        if self.peek() != Some(b'"') {
            return Err(StratumParseError::InvalidJson("expected quote"));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    if self.pos >= self.bytes.len() {
                        return Err(StratumParseError::InvalidJson("unterminated escape"));
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    let ch = match esc {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        _ => return Err(StratumParseError::InvalidJson("unsupported escape")),
                    };
                    out.push(ch);
                }
                0x00..=0x1F => {
                    return Err(StratumParseError::InvalidJson("unescaped control char"))
                }
                _ => {
                    if b < 0x80 {
                        out.push(b as char);
                    } else {
                        // Safe UTF-8 slice recovery from original &str boundary
                        self.pos -= 1;
                        let rem = std::str::from_utf8(&self.bytes[self.pos..])
                            .map_err(|_| StratumParseError::InvalidJson("invalid utf8"))?;
                        let ch = rem
                            .chars()
                            .next()
                            .ok_or(StratumParseError::InvalidJson("eof in utf8"))?;
                        out.push(ch);
                        self.pos += ch.len_utf8();
                    }
                }
            }
            if out.len() > MAX_PARAM_LEN {
                return Err(StratumParseError::InvalidJson("string exceeds max length"));
            }
        }
        Err(StratumParseError::InvalidJson("unterminated string"))
    }

    fn parse_int(&mut self) -> Result<JsonVal, StratumParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let digit_start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == digit_start {
            return Err(StratumParseError::InvalidJson("invalid number"));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| StratumParseError::InvalidJson("bad number utf8"))?;
        let val = s
            .parse::<i64>()
            .map_err(|_| StratumParseError::InvalidJson("integer out of range"))?;
        Ok(JsonVal::Int(val))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, StratumParseError> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            if items.len() >= MAX_STRATUM_PARAMS {
                return Err(StratumParseError::TooManyParams);
            }
            let v = self.parse_value(depth)?;
            items.push(v);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(StratumParseError::InvalidJson("expected ',' or ']'")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, StratumParseError> {
        self.pos += 1; // '{'
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(fields));
        }
        loop {
            if fields.len() >= 16 {
                return Err(StratumParseError::InvalidJson("too many object fields"));
            }
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(StratumParseError::InvalidJson("expected ':'"));
            }
            self.pos += 1;
            let v = self.parse_value(depth)?;
            fields.push((k, v));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(fields));
                }
                _ => return Err(StratumParseError::InvalidJson("expected ',' or '}'")),
            }
        }
    }
}

/// Strictly parse a single Stratum JSON-RPC line into a typed `StratumRequest`.
pub fn parse_stratum_request(line: &str) -> Result<StratumRequest, StratumParseError> {
    if line.len() > MAX_STRATUM_LINE_BYTES {
        return Err(StratumParseError::LineTooLong);
    }
    let mut cur = JsonCursor::new(line);
    let root = cur.parse_value(0)?;
    cur.skip_ws();
    if cur.pos != cur.bytes.len() {
        return Err(StratumParseError::InvalidJson("trailing garbage"));
    }

    let JsonVal::Object(fields) = root else {
        return Err(StratumParseError::InvalidJson("root must be object"));
    };

    let mut id = RpcId::Null;
    let mut method: Option<String> = None;
    let mut params: Vec<String> = Vec::new();

    for (k, v) in fields {
        match k.as_str() {
            "id" => match v {
                JsonVal::Null => id = RpcId::Null,
                JsonVal::Int(n) => id = RpcId::Int(n),
                JsonVal::Str(s) => id = RpcId::Str(s),
                _ => return Err(StratumParseError::InvalidJson("invalid id type")),
            },
            "method" => match v {
                JsonVal::Str(s) => method = Some(s),
                _ => return Err(StratumParseError::InvalidJson("method must be string")),
            },
            "params" => match v {
                JsonVal::Array(arr) => {
                    for item in arr {
                        let s = match item {
                            JsonVal::Str(s) => s,
                            JsonVal::Int(n) => n.to_string(),
                            JsonVal::Bool(b) => b.to_string(),
                            JsonVal::Null => String::new(),
                            _ => {
                                return Err(StratumParseError::InvalidJson(
                                    "nested param not supported",
                                ))
                            }
                        };
                        params.push(s);
                    }
                }
                JsonVal::Null => {}
                _ => return Err(StratumParseError::InvalidJson("params must be array")),
            },
            "jsonrpc" => {}
            _ => {}
        }
    }

    let method = method.ok_or(StratumParseError::MissingMethod)?;
    Ok(StratumRequest { id, method, params })
}

// ---------------------------------------------------------------------------
// Bounded Share Deduplication Cache
// ---------------------------------------------------------------------------

/// Fixed-budget FIFO deduplication cache preventing unbounded memory growth under share floods.
pub struct BoundedDedupCache {
    capacity: usize,
    set: HashSet<(String, u64)>,
    order: VecDeque<(String, u64)>,
}

impl BoundedDedupCache {
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(64);
        Self {
            capacity: cap,
            set: HashSet::with_capacity(cap.min(16_384)),
            order: VecDeque::with_capacity(cap.min(16_384)),
        }
    }

    /// Insert `(job_id, nonce)`. Returns `true` if newly inserted, `false` if duplicate.
    pub fn insert(&mut self, job_id: String, nonce: u64) -> bool {
        let key = (job_id, nonce);
        if self.set.contains(&key) {
            return false;
        }
        while self.order.len() >= self.capacity {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.set.insert(key.clone());
        self.order.push_back(key);
        true
    }

    /// Remove all entries whose `job_id` is not in `active_jobs`.
    pub fn retain_jobs(&mut self, active_jobs: &HashSet<String>) {
        self.set.retain(|(jid, _)| active_jobs.contains(jid));
        self.order.retain(|(jid, _)| active_jobs.contains(jid));
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Restart-Safe Persistent Append-Only Share & Block Ledger
// ---------------------------------------------------------------------------

/// Recovered state after replaying the persistent pool ledger on startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveredLedgerState {
    pub accepted_shares: u64,
    pub blocks_found: u64,
    pub total_minted_atomic: u64,
    pub total_dev_atomic: u64,
    pub worker_shares: HashMap<String, u64>,
    pub worker_share_work: HashMap<String, u128>,
    pub anchor_height: Option<u64>,
    pub anchor_timestamp: Option<i64>,
    pub anchor_difficulty: Option<u128>,
    pub last_block_height: Option<u64>,
    pub last_block_id: Option<[u8; 32]>,
    pub last_block_time: Option<i64>,
    pub last_block_diff: Option<u128>,
    pub last_next_block_diff: Option<u128>,
    pub seen_pairs: HashSet<(String, u64)>,
}

/// Append-only fsync-backed JSONL accounting journal for shares and found blocks.
pub struct ShareLedger {
    path: PathBuf,
    file: File,
}

impl ShareLedger {
    /// Open or create the ledger file, replaying existing valid entries for restart recovery.
    pub fn open_and_recover(path: &Path) -> io::Result<(Self, RecoveredLedgerState)> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }

        let mut recovered = RecoveredLedgerState::default();
        if path.exists() {
            let f = File::open(path)?;
            let mut reader = BufReader::new(f);
            let mut line_no = 0usize;
            while let Some(line) = read_bounded_line(&mut reader, MAX_STRATUM_LINE_BYTES)? {
                line_no += 1;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Err(e) = apply_ledger_line(trimmed, &mut recovered) {
                    eprintln!(
                        "[ledger] skipping malformed/truncated record at line {line_no}: {e:?}"
                    );
                }
            }
        }

        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok((
            Self {
                path: path.to_path_buf(),
                file,
            },
            recovered,
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Persist an accepted share with `sync_data()` durability.
    pub fn record_share(
        &mut self,
        ts: i64,
        worker: &str,
        job_id: &str,
        height: u64,
        nonce: u64,
        share_diff: u128,
        pow_hash_hex: &str,
    ) -> io::Result<()> {
        let line = format!(
            "{{\"type\":\"share\",\"ts\":{},\"worker\":\"{}\",\"job_id\":\"{}\",\"height\":{},\"nonce\":\"{:016x}\",\"share_diff\":\"{}\",\"pow\":\"{}\"}}\n",
            ts,
            escape_json_str(worker),
            escape_json_str(job_id),
            height,
            nonce,
            share_diff,
            escape_json_str(pow_hash_hex),
        );
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()
    }

    /// Persist the immutable ASERT anchor once when initializing a new ledger.
    pub fn record_anchor(&mut self, height: u64, ts: i64, difficulty: u128) -> io::Result<()> {
        let line = format!(
            "{{\"type\":\"anchor\",\"height\":{},\"ts\":{},\"difficulty\":\"{}\"}}\n",
            height, ts, difficulty,
        );
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()
    }

    /// Persist a found block (including the ASERT `next_block_diff` computed for `height + 1`)
    /// with `sync_data()` durability.
    #[allow(clippy::too_many_arguments)]
    pub fn record_block(
        &mut self,
        ts: i64,
        worker: &str,
        job_id: &str,
        height: u64,
        nonce: u64,
        block_diff: u128,
        next_block_diff: u128,
        total_atomic: u64,
        dev_atomic: u64,
        block_id_hex: &str,
        pow_hash_hex: &str,
    ) -> io::Result<()> {
        let line = format!(
            "{{\"type\":\"block\",\"ts\":{},\"worker\":\"{}\",\"job_id\":\"{}\",\"height\":{},\"nonce\":\"{:016x}\",\"block_diff\":\"{}\",\"next_block_diff\":\"{}\",\"total_atomic\":{},\"dev_atomic\":{},\"block_id\":\"{}\",\"pow\":\"{}\"}}\n",
            ts,
            escape_json_str(worker),
            escape_json_str(job_id),
            height,
            nonce,
            block_diff,
            next_block_diff,
            total_atomic,
            dev_atomic,
            escape_json_str(block_id_hex),
            escape_json_str(pow_hash_hex),
        );
        self.file.write_all(line.as_bytes())?;
        self.file.sync_data()
    }
}

fn hex_decode_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let bytes = hex.as_bytes();
    for i in 0..32 {
        let hi = hex_nibble(bytes[2 * i])?;
        let lo = hex_nibble(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn apply_ledger_line(line: &str, st: &mut RecoveredLedgerState) -> Result<(), StratumParseError> {
    let mut cur = JsonCursor::new(line);
    let JsonVal::Object(fields) = cur.parse_value(0)? else {
        return Err(StratumParseError::InvalidJson("ledger line not object"));
    };

    let get_str = |k: &str| -> Option<&str> {
        fields.iter().find_map(|(fk, fv)| {
            if fk == k {
                if let JsonVal::Str(s) = fv {
                    return Some(s.as_str());
                }
            }
            None
        })
    };
    let get_i64 = |k: &str| -> Option<i64> {
        fields.iter().find_map(|(fk, fv)| {
            if fk == k {
                if let JsonVal::Int(n) = fv {
                    return Some(*n);
                }
            }
            None
        })
    };

    let rec_type = get_str("type").ok_or(StratumParseError::InvalidJson("missing type"))?;

    match rec_type {
        "anchor" => {
            if st.anchor_height.is_none() {
                let height = get_i64("height")
                    .ok_or(StratumParseError::InvalidJson("missing anchor height"))?
                    as u64;
                let ts =
                    get_i64("ts").ok_or(StratumParseError::InvalidJson("missing anchor ts"))?;
                let diff: u128 = get_str("difficulty")
                    .and_then(|s| s.parse().ok())
                    .ok_or(StratumParseError::InvalidJson("missing anchor difficulty"))?;
                st.anchor_height = Some(height);
                st.anchor_timestamp = Some(ts);
                st.anchor_difficulty = Some(diff.max(1));
            }
        }
        "share" => {
            let job_id = get_str("job_id")
                .ok_or(StratumParseError::InvalidJson("missing job_id"))?
                .to_string();
            let nonce_hex =
                get_str("nonce").ok_or(StratumParseError::InvalidJson("missing nonce"))?;
            let nonce = u64::from_str_radix(nonce_hex, 16)
                .map_err(|_| StratumParseError::InvalidJson("bad nonce hex"))?;
            // Idempotent replay: never double-count the same (job_id, nonce)
            if !st.seen_pairs.insert((job_id, nonce)) {
                return Ok(());
            }
            let worker = get_str("worker")
                .ok_or(StratumParseError::InvalidJson("missing worker"))?
                .to_string();
            let sdiff: u128 = get_str("share_diff")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
            st.accepted_shares += 1;
            *st.worker_shares.entry(worker.clone()).or_insert(0) += 1;
            *st.worker_share_work.entry(worker).or_insert(0) += sdiff;
        }
        "block" => {
            let height =
                get_i64("height").ok_or(StratumParseError::InvalidJson("missing height"))? as u64;
            let ts = get_i64("ts").unwrap_or(0);
            let total_atomic = get_i64("total_atomic").unwrap_or(0) as u64;
            let dev_atomic = get_i64("dev_atomic").unwrap_or(0) as u64;
            let bdiff: u128 = get_str("block_diff")
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
            let next_bdiff: Option<u128> = get_str("next_block_diff").and_then(|s| s.parse().ok());
            let bid = get_str("block_id").and_then(hex_decode_32);

            st.blocks_found += 1;
            st.total_minted_atomic = st.total_minted_atomic.saturating_add(total_atomic);
            st.total_dev_atomic = st.total_dev_atomic.saturating_add(dev_atomic);
            st.last_block_height = Some(height);
            st.last_block_time = Some(ts);
            st.last_block_diff = Some(bdiff);
            st.last_next_block_diff = next_bdiff;
            st.last_block_id = bid;
        }
        _ => return Err(StratumParseError::InvalidJson("unknown ledger type")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn bounded_line_reader_enforces_limit_and_strips_crlf() {
        let mut cur = Cursor::new(b"{\"id\":1}\r\n{\"id\":2}\n");
        assert_eq!(
            read_bounded_line(&mut cur, 64).unwrap(),
            Some("{\"id\":1}".to_string())
        );
        assert_eq!(
            read_bounded_line(&mut cur, 64).unwrap(),
            Some("{\"id\":2}".to_string())
        );
        assert_eq!(read_bounded_line(&mut cur, 64).unwrap(), None);

        let oversized = vec![b'a'; 100];
        let mut cur2 = Cursor::new(oversized);
        let err = read_bounded_line(&mut cur2, 64).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn strict_stratum_json_parser_handles_valid_and_rejects_malformed() {
        let req = parse_stratum_request(
            r#"{"id":42,"method":"mining.submit","params":["tc1addr.rig01","00000001","00010000000001ff"]}"#,
        )
        .expect("valid submit");
        assert_eq!(req.id, RpcId::Int(42));
        assert_eq!(req.method, "mining.submit");
        assert_eq!(
            req.params,
            vec!["tc1addr.rig01", "00000001", "00010000000001ff"]
        );

        let req_str_id = parse_stratum_request(
            r#"{"id":"abc-1","method":"mining.subscribe","params":["tensorhash-miner/1.2.0"]}"#,
        )
        .expect("valid string id");
        assert_eq!(req_str_id.id, RpcId::Str("abc-1".to_string()));
        assert_eq!(req_str_id.id.to_json_raw(), "\"abc-1\"");

        // Reject missing method, trailing garbage, control chars, or too many params
        assert!(parse_stratum_request(r#"{"id":1,"params":[]}"#).is_err());
        assert!(parse_stratum_request(r#"{"id":1,"method":"x"} trailing"#).is_err());
        assert!(parse_stratum_request("{\"id\":1,\"method\":\"x\x07\"}").is_err());
        assert!(parse_stratum_request(
            r#"{"id":1,"method":"x","params":["1","2","3","4","5","6","7","8","9","10","11","12","13","14","15","16","17"]}"#
        )
        .is_err());
    }

    #[test]
    fn worker_name_validation_and_constant_time_token() {
        assert!(validate_worker_name("tc1qxyz123.rig_01-gpu"));
        assert!(!validate_worker_name(""));
        assert!(!validate_worker_name(".bad"));
        assert!(!validate_worker_name("bad."));
        assert!(!validate_worker_name("bad worker"));
        assert!(!validate_worker_name("bad\"quote"));
        assert!(!validate_worker_name(&"a".repeat(MAX_WORKER_NAME_LEN + 1)));

        assert!(constant_time_eq(b"secret123", b"secret123"));
        assert!(!constant_time_eq(b"secret123", b"secret124"));
        assert!(!constant_time_eq(b"secret123", b"secret"));
    }

    #[test]
    fn bounded_dedup_cache_evicts_oldest_and_prunes_stale_jobs() {
        let mut cache = BoundedDedupCache::new(64);
        for i in 0..80u64 {
            assert!(cache.insert("j1".to_string(), i));
        }
        assert_eq!(cache.len(), 64);
        // Oldest entries (0..16) were evicted; recent (16..80) remain deduplicated
        assert!(!cache.insert("j1".to_string(), 79));
        assert!(cache.insert("j1".to_string(), 0));
        assert_eq!(cache.len(), 64);

        let mut keep = HashSet::new();
        keep.insert("j2".to_string());
        cache.retain_jobs(&keep);
        assert!(cache.is_empty());
    }

    #[test]
    fn share_ledger_persists_and_recovers_idempotently() {
        let tmp = std::env::temp_dir().join(format!(
            "tensorcash_ledger_test_{}.jsonl",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        {
            let (mut ledger, rec0) = ShareLedger::open_and_recover(&tmp).unwrap();
            assert_eq!(rec0.accepted_shares, 0);
            ledger.record_anchor(0, 1_797_750_000, 16384).unwrap();
            ledger
                .record_share(
                    1_797_750_010,
                    "tc1w.rig1",
                    "00000001",
                    1,
                    0x0001_0000_0000_0007,
                    4096,
                    "abcd",
                )
                .unwrap();
            // Duplicate record of identical (job_id, nonce) must be idempotent on replay
            ledger
                .record_share(
                    1_797_750_010,
                    "tc1w.rig1",
                    "00000001",
                    1,
                    0x0001_0000_0000_0007,
                    4096,
                    "abcd",
                )
                .unwrap();
            ledger
                .record_block(
                    1_797_750_015,
                    "tc1w.rig1",
                    "00000001",
                    1,
                    0x0001_0000_0000_0007,
                    16384,
                    16478,
                    100_000_000,
                    7_500_000,
                    &"11".repeat(32),
                    "abcd",
                )
                .unwrap();
        }

        // Reopen and verify full recovery including immutable ASERT anchor and next_block_diff
        let (_ledger, rec) = ShareLedger::open_and_recover(&tmp).unwrap();
        assert_eq!(rec.anchor_height, Some(0));
        assert_eq!(rec.anchor_timestamp, Some(1_797_750_000));
        assert_eq!(rec.anchor_difficulty, Some(16384));
        assert_eq!(rec.accepted_shares, 1);
        assert_eq!(rec.worker_shares.get("tc1w.rig1"), Some(&1));
        assert_eq!(rec.worker_share_work.get("tc1w.rig1"), Some(&4096));
        assert_eq!(rec.blocks_found, 1);
        assert_eq!(rec.total_minted_atomic, 100_000_000);
        assert_eq!(rec.total_dev_atomic, 7_500_000);
        assert_eq!(rec.last_block_height, Some(1));
        assert_eq!(rec.last_block_diff, Some(16384));
        assert_eq!(rec.last_next_block_diff, Some(16478));
        assert_eq!(rec.last_block_id, Some([0x11u8; 32]));

        let _ = std::fs::remove_file(&tmp);
    }
}
