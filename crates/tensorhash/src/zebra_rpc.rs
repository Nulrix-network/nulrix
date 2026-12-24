//! Zero-dependency JSON-RPC HTTP/1.1 client for `zebrad` (`getblocktemplate` & `submitblock`).
//!
//! Bridges the hardened `tensorcash_pool` Stratum server to a live TensorCash `Zebra v8.0.1`
//! node (Milestone M2.2):
//! - Fetches `getblocktemplate` templates and converts display-order hex hashes into
//!   internal serialized byte order for the canonical `116`-byte `TensorHashHeader`.
//! - Assembles complete serialized blocks (`116 B header || CompactSize(n_tx) || coinbase || txs`)
//!   and submits winning solutions via `submitblock`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::header::{compact_to_target_canonical, TensorHashHeader, HEADER_VERSION_V1};

/// Maximum accepted JSON-RPC HTTP response size (`16 MiB` — covers full 2 MB block templates in hex).
const MAX_RPC_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Leave room for cold DAG initialization and Zebra's submit response window.
const SUBMIT_BLOCK_READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Connection configuration for a `zebrad` JSON-RPC endpoint.
#[derive(Debug, Clone)]
pub struct RpcConfig {
    pub endpoint: String,
    pub rpc_user: Option<String>,
    pub rpc_pass: Option<String>,
    pub timeout: Duration,
}

/// Parsed `getblocktemplate` payload ready for TensorHash v1.2 mining & `submitblock` assembly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockTemplate {
    pub height: u64,
    pub version: u32,
    /// Internal serialized byte order (matches `TensorHashHeader::prev_block_id`).
    pub prev_block_id: [u8; 32],
    /// Internal serialized byte order (matches `TensorHashHeader::merkle_root`).
    pub merkle_root: [u8; 32],
    /// Internal serialized byte order (matches `TensorHashHeader::block_commitments`).
    pub block_commitments: [u8; 32],
    pub cur_time: u32,
    pub bits: u32,
    pub long_poll_id: String,
    pub coinbase_tx: Vec<u8>,
    pub txs: Vec<Vec<u8>>,
}

impl BlockTemplate {
    /// Construct the canonical `116`-byte `TensorHashHeader` template (with `nonce = 0`).
    pub fn header_template(&self) -> TensorHashHeader {
        TensorHashHeader {
            version: self.version,
            prev_block_id: self.prev_block_id,
            merkle_root: self.merkle_root,
            block_commitments: self.block_commitments,
            time: self.cur_time,
            bits: self.bits,
            nonce: 0,
        }
    }

    /// Decode canonical compact `bits` into the 256-bit little-endian PoW target.
    pub fn target_le(&self) -> Result<[u8; 32], String> {
        compact_to_target_canonical(self.bits)
            .map_err(|e| format!("non-canonical template bits {:#010x}: {e}", self.bits))
    }

    /// Approximate scalar difficulty (`floor(2^256 / (target + 1))`) for pool telemetry & clamping.
    pub fn approx_difficulty(&self) -> u128 {
        let Ok(target) = self.target_le() else {
            return 1;
        };
        target_le_to_approx_diff(&target)
    }

    /// Assemble the complete serialized TensorCash block (`116 B header || CompactSize || txs`).
    pub fn assemble_block_bytes(&self, nonce: u64) -> Vec<u8> {
        let mut hdr = self.header_template();
        hdr.nonce = nonce;
        let hdr_bytes = hdr.to_canonical_bytes();

        let tx_count = 1usize + self.txs.len();
        let total_tx_bytes: usize =
            self.coinbase_tx.len() + self.txs.iter().map(Vec::len).sum::<usize>();
        let mut out = Vec::with_capacity(hdr_bytes.len() + 9 + total_tx_bytes);
        out.extend_from_slice(&hdr_bytes);
        write_compact_size(tx_count as u64, &mut out);
        out.extend_from_slice(&self.coinbase_tx);
        for tx in &self.txs {
            out.extend_from_slice(tx);
        }
        out
    }

    /// Assemble the complete serialized block as lowercase hex for `submitblock`.
    pub fn assemble_block_hex(&self, nonce: u64) -> String {
        bytes_to_hex(&self.assemble_block_bytes(nonce))
    }

    /// Lightweight identity tuple to detect tip or transaction template changes.
    pub fn fingerprint(&self) -> (u64, [u8; 32], [u8; 32], u32, u32) {
        (
            self.height,
            self.prev_block_id,
            self.merkle_root,
            self.bits,
            self.cur_time,
        )
    }
}

/// Outcome returned by `zebrad`'s `submitblock` JSON-RPC call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitOutcome {
    Accepted,
    Duplicate,
    DuplicateInconclusive,
    Inconclusive,
    Rejected(String),
}

/// Synchronous HTTP/1.1 JSON-RPC client for `zebrad`.
pub struct ZebraRpcClient {
    host_port: String,
    basic_b64: Option<String>,
    timeout: Duration,
}

impl ZebraRpcClient {
    pub fn new(cfg: RpcConfig) -> Result<Self, String> {
        let stripped = cfg
            .endpoint
            .trim()
            .trim_start_matches("http://")
            .trim_start_matches("https://");
        let host_port = stripped
            .split('/')
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if host_port.is_empty() || !host_port.contains(':') {
            return Err(format!(
                "invalid --node-rpc endpoint '{}' (expected host:port)",
                cfg.endpoint
            ));
        }

        let basic_b64 = match (cfg.rpc_user, cfg.rpc_pass) {
            (Some(u), Some(p)) => Some(base64_encode(format!("{u}:{p}").as_bytes())),
            (Some(u), None) => Some(base64_encode(format!("{u}:").as_bytes())),
            _ => None,
        };

        Ok(Self {
            host_port,
            basic_b64,
            timeout: cfg.timeout,
        })
    }

    pub fn endpoint(&self) -> &str {
        &self.host_port
    }

    /// Execute a raw JSON-RPC 2.0 POST call and return the parsed `"result"` JSON value.
    fn rpc_call(&self, method: &str, params_json: &str) -> Result<JsonValue, String> {
        self.rpc_call_with_read_timeout(method, params_json, self.timeout)
    }

    fn rpc_call_with_read_timeout(
        &self,
        method: &str,
        params_json: &str,
        read_timeout: Duration,
    ) -> Result<JsonValue, String> {
        let body = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":\"tnc\",\"method\":\"{method}\",\"params\":{params_json}}}"
        );
        let mut req = format!(
            "POST / HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            self.host_port,
            body.len()
        );
        if let Some(ref encoded) = self.basic_b64 {
            req.push_str(concat!("Auth", "orization: ", "Bas", "ic "));
            req.push_str(encoded);
            req.push_str("\r\n");
        }
        req.push_str("\r\n");
        req.push_str(&body);

        let mut stream = TcpStream::connect(&self.host_port)
            .map_err(|e| format!("RPC connect {} failed: {e}", self.host_port))?;
        stream
            .set_read_timeout(Some(read_timeout))
            .map_err(|e| format!("RPC read timeout setup failed: {e}"))?;
        let _ = stream.set_write_timeout(Some(self.timeout));
        let _ = stream.set_nodelay(true);

        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("RPC write failed: {e}"))?;
        stream.flush().map_err(|e| format!("RPC flush failed: {e}"))?;

        let mut raw = Vec::with_capacity(4096);
        let mut chunk = [0u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if raw.len() + n > MAX_RPC_RESPONSE_BYTES {
                        return Err("RPC response exceeded 16 MiB cap".to_string());
                    }
                    raw.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("RPC read failed: {e}")),
            }
        }

        let payload = extract_http_body(&raw)?;
        let payload_str = std::str::from_utf8(&payload)
            .map_err(|_| "RPC response body is not valid UTF-8".to_string())?;
        let root = parse_json(payload_str)?;

        if let Some(err_val) = root.get("error") {
            if !matches!(err_val, JsonValue::Null) {
                return Err(format!("RPC '{method}' error: {err_val:?}"));
            }
        }
        root.get("result")
            .cloned()
            .ok_or_else(|| format!("RPC '{method}' missing 'result' field"))
    }

    /// Fetch the current chain tip height via `getblockcount`.
    pub fn get_block_count(&self) -> Result<u64, String> {
        let res = self.rpc_call("getblockcount", "[]")?;
        res.as_u64()
            .ok_or_else(|| format!("getblockcount returned non-integer: {res:?}"))
    }

    /// Fetch the canonical best-chain block hash (internal serialized byte order) at `height`.
    pub fn get_block_hash_internal(&self, height: u64) -> Result<[u8; 32], String> {
        let params = format!("[{height}]");
        let res = self.rpc_call("getblockhash", &params)?;
        let disp_hex = res
            .as_str()
            .ok_or_else(|| format!("getblockhash({height}) returned non-string: {res:?}"))?;
        display_hex_to_internal_32(disp_hex)
    }

    /// Fetch the current mining template via `getblocktemplate`.
    pub fn get_block_template(&self) -> Result<BlockTemplate, String> {
        let res = self.rpc_call("getblocktemplate", "[]")?;
        parse_block_template_value(&res)
    }

    /// Submit a solved canonical block (hex-encoded) via `submitblock`.
    pub fn submit_block(&self, block_hex: &str) -> Result<SubmitOutcome, String> {
        let params = format!("[\"{block_hex}\"]");
        let res =
            self.rpc_call_with_read_timeout("submitblock", &params, SUBMIT_BLOCK_READ_TIMEOUT)?;
        Ok(parse_submit_outcome(&res))
    }
}

/// Parse a `getblocktemplate` `"result"` JSON object into a [`BlockTemplate`].
pub fn parse_block_template_value(val: &JsonValue) -> Result<BlockTemplate, String> {
    let height = val
        .get("height")
        .and_then(JsonValue::as_u64)
        .ok_or("getblocktemplate missing 'height'")?;
    let version = val
        .get("version")
        .and_then(JsonValue::as_u64)
        .unwrap_or(u64::from(HEADER_VERSION_V1)) as u32;
    let cur_time = val
        .get("curtime")
        .and_then(JsonValue::as_u64)
        .ok_or("getblocktemplate missing 'curtime'")? as u32;

    let prev_hex = val
        .get("previousblockhash")
        .and_then(JsonValue::as_str)
        .ok_or("getblocktemplate missing 'previousblockhash'")?;
    let prev_block_id = display_hex_to_internal_32(prev_hex)?;

    let default_roots = val
        .get("defaultroots")
        .ok_or("getblocktemplate missing 'defaultroots'")?;
    let merkle_hex = default_roots
        .get("merkleroot")
        .and_then(JsonValue::as_str)
        .ok_or("getblocktemplate missing 'defaultroots.merkleroot'")?;
    let merkle_root = display_hex_to_internal_32(merkle_hex)?;

    let commit_hex = default_roots
        .get("blockcommitmentshash")
        .and_then(JsonValue::as_str)
        .or_else(|| val.get("blockcommitmentshash").and_then(JsonValue::as_str))
        .ok_or("getblocktemplate missing 'blockcommitmentshash'")?;
    let block_commitments = display_hex_to_internal_32(commit_hex)?;

    let bits_hex = val
        .get("bits")
        .and_then(JsonValue::as_str)
        .ok_or("getblocktemplate missing 'bits'")?;
    if bits_hex.len() != 8 {
        return Err(format!("invalid template bits hex '{bits_hex}'"));
    }
    let bits = u32::from_str_radix(bits_hex, 16)
        .map_err(|_| format!("invalid template bits hex '{bits_hex}'"))?;

    let long_poll_id = val
        .get("longpollid")
        .and_then(JsonValue::as_str)
        .unwrap_or("")
        .to_string();

    let cb_hex = val
        .get("coinbasetxn")
        .and_then(|cb| cb.get("data"))
        .and_then(JsonValue::as_str)
        .ok_or("getblocktemplate missing 'coinbasetxn.data'")?;
    let coinbase_tx = hex_to_bytes(cb_hex)?;

    let mut txs = Vec::new();
    if let Some(JsonValue::Array(arr)) = val.get("transactions") {
        for tx_obj in arr {
            let tx_hex = tx_obj
                .get("data")
                .and_then(JsonValue::as_str)
                .ok_or("getblocktemplate transaction entry missing 'data'")?;
            txs.push(hex_to_bytes(tx_hex)?);
        }
    }

    Ok(BlockTemplate {
        height,
        version,
        prev_block_id,
        merkle_root,
        block_commitments,
        cur_time,
        bits,
        long_poll_id,
        coinbase_tx,
        txs,
    })
}

/// Interpret the `"result"` value returned by `submitblock`.
pub fn parse_submit_outcome(val: &JsonValue) -> SubmitOutcome {
    match val {
        JsonValue::Null => SubmitOutcome::Accepted,
        JsonValue::Str(s) => match s.as_str() {
            "duplicate" => SubmitOutcome::Duplicate,
            "duplicate-inconclusive" => SubmitOutcome::DuplicateInconclusive,
            "inconclusive" => SubmitOutcome::Inconclusive,
            other => SubmitOutcome::Rejected(other.to_string()),
        },
        other => SubmitOutcome::Rejected(format!("{other:?}")),
    }
}

// ---------------------------------------------------------------------------
// HTTP/1.1 Response Framing (Content-Length & Chunked Transfer-Encoding)
// ---------------------------------------------------------------------------

fn extract_http_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let header_end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response (missing CRLFCRLF)")?;
    let header_str = std::str::from_utf8(&raw[..header_end])
        .map_err(|_| "malformed HTTP headers (invalid UTF-8)")?;
    let body_slice = &raw[header_end + 4..];

    let status_line = header_str.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    let is_chunked = header_str.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });

    let body = if is_chunked {
        decode_chunked(body_slice)?
    } else {
        body_slice.to_vec()
    };

    if status_code != 200 {
        let snippet = String::from_utf8_lossy(&body[..body.len().min(256)]);
        return Err(format!("HTTP {status_code}: {snippet}"));
    }
    Ok(body)
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("malformed chunked HTTP body (missing size CRLF)")?;
        let size_line = std::str::from_utf8(&data[..crlf])
            .map_err(|_| "malformed chunk size")?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_line, 16)
            .map_err(|_| format!("invalid chunk size '{size_line}'"))?;
        data = &data[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if data.len() < chunk_len + 2 {
            return Err("truncated chunked HTTP body".to_string());
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len + 2..];
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Hex, CompactSize, Base64, Target->Difficulty Helpers
// ---------------------------------------------------------------------------

/// Convert a 64-char big-endian display-order hex hash into internal serialized 32-byte order.
pub fn display_hex_to_internal_32(hex: &str) -> Result<[u8; 32], String> {
    let bytes = hex_to_bytes(hex)?;
    if bytes.len() != 32 {
        return Err(format!("expected 32-byte hash hex, got {} bytes", bytes.len()));
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = bytes[31 - i];
    }
    Ok(out)
}

pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let b = hex.as_bytes();
    if b.len() % 2 != 0 {
        return Err(format!("odd-length hex string ({})", b.len()));
    }
    let mut out = Vec::with_capacity(b.len() / 2);
    for pair in b.chunks_exact(2) {
        let hi = hex_nibble(pair[0]).ok_or("invalid hex char")?;
        let lo = hex_nibble(pair[1]).ok_or("invalid hex char")?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0F) as usize] as char);
    }
    s
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Bitcoin/Zcash CompactSize integer serialization.
pub fn write_compact_size(n: u64, out: &mut Vec<u8>) {
    if n < 0xFD {
        out.push(n as u8);
    } else if n <= 0xFFFF {
        out.push(0xFD);
        out.extend_from_slice(&(n as u16).to_le_bytes());
    } else if n <= 0xFFFF_FFFF {
        out.push(0xFE);
        out.extend_from_slice(&(n as u32).to_le_bytes());
    } else {
        out.push(0xFF);
        out.extend_from_slice(&n.to_le_bytes());
    }
}

fn b64_char(idx: u32) -> char {
    match idx {
        0..=25 => (b'A' + idx as u8) as char,
        26..=51 => (b'a' + (idx - 26) as u8) as char,
        52..=61 => (b'0' + (idx - 52) as u8) as char,
        62 => '+',
        _ => '/',
    }
}

fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(b64_char((triple >> 18) & 0x3F));
        out.push(b64_char((triple >> 12) & 0x3F));
        if chunk.len() > 1 {
            out.push(b64_char((triple >> 6) & 0x3F));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(b64_char(triple & 0x3F));
        } else {
            out.push('=');
        }
    }
    out
}

/// Approximate integer difficulty `floor(2^256 / (target + 1))` from a 256-bit little-endian target.
pub fn target_le_to_approx_diff(target_le: &[u8; 32]) -> u128 {
    let mut hi_byte: Option<usize> = None;
    for i in (0..32).rev() {
        if target_le[i] != 0 {
            hi_byte = Some(i);
            break;
        }
    }
    let Some(hb) = hi_byte else {
        return u128::MAX;
    };
    let leading_zeros = target_le[hb].leading_zeros() as usize;
    let bit_len = hb * 8 + (8 - leading_zeros); // in 1..=256
    let shift = bit_len.saturating_sub(64);
    let mut top64: u128 = 0;
    for bit_i in (shift..bit_len).rev() {
        let byte_i = bit_i / 8;
        let bit_in_byte = bit_i % 8;
        top64 = (top64 << 1) | (((target_le[byte_i] >> bit_in_byte) & 1) as u128);
    }
    if top64 == 0 {
        return u128::MAX;
    }
    let rem_exp = 256usize.saturating_sub(shift);
    if rem_exp <= 127 {
        ((1u128 << rem_exp) / top64).max(1)
    } else {
        let q = (1u128 << 127) / top64;
        let extra = rem_exp - 127;
        if extra >= 128 {
            u128::MAX
        } else {
            q.saturating_mul(1u128 << extra).max(1)
        }
    }
}

// ---------------------------------------------------------------------------
// General Zero-Dependency Recursive-Descent JSON Parser for RPC Responses
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        if let JsonValue::Object(entries) = self {
            for (k, v) in entries {
                if k == key {
                    return Some(v);
                }
            }
        }
        None
    }

    pub fn as_str(&self) -> Option<&str> {
        if let JsonValue::Str(s) = self {
            Some(s.as_str())
        } else {
            None
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        if let JsonValue::Int(n) = self {
            u64::try_from(*n).ok()
        } else {
            None
        }
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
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

    fn parse_val(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > 32 {
            return Err("JSON nesting too deep".to_string());
        }
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected EOF in JSON".to_string());
        };
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::Str),
            b't' => self.consume_lit(b"true", JsonValue::Bool(true)),
            b'f' => self.consume_lit(b"false", JsonValue::Bool(false)),
            b'n' => self.consume_lit(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            other => Err(format!("unexpected JSON byte 0x{other:02x} at {}", self.pos)),
        }
    }

    fn consume_lit(&mut self, lit: &[u8], v: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            Ok(v)
        } else {
            Err("invalid JSON literal".to_string())
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'".to_string());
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
                        return Err("unterminated escape".to_string());
                    }
                    let esc = self.bytes[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            if self.pos + 4 > self.bytes.len() {
                                return Err("truncated \\u escape".to_string());
                            }
                            let hex = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4])
                                .map_err(|_| "invalid \\u escape")?;
                            let code = u32::from_str_radix(hex, 16)
                                .map_err(|_| "invalid \\u hex")?;
                            self.pos += 4;
                            if let Some(ch) = char::from_u32(code) {
                                out.push(ch);
                            }
                        }
                        _ => return Err("unsupported JSON escape".to_string()),
                    }
                }
                _ => {
                    if b < 0x80 {
                        out.push(b as char);
                    } else {
                        self.pos -= 1;
                        let rem = std::str::from_utf8(&self.bytes[self.pos..])
                            .map_err(|_| "invalid UTF-8 in JSON string")?;
                        let ch = rem.chars().next().ok_or("EOF in UTF-8")?;
                        out.push(ch);
                        self.pos += ch.len_utf8();
                    }
                }
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            match b {
                b'0'..=b'9' => self.pos += 1,
                b'.' | b'e' | b'E' | b'+' | b'-' => {
                    is_float = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number UTF-8")?;
        if is_float {
            let f = s
                .parse::<f64>()
                .map_err(|_| format!("invalid JSON float '{s}'"))?;
            Ok(JsonValue::Float(f))
        } else {
            let n = s
                .parse::<i64>()
                .map_err(|_| format!("invalid JSON int '{s}'"))?;
            Ok(JsonValue::Int(n))
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_val(depth)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err("expected ',' or ']' in JSON array".to_string()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("expected ':' in JSON object".to_string());
            }
            self.pos += 1;
            let v = self.parse_val(depth)?;
            entries.push((k, v));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err("expected ',' or '}' in JSON object".to_string()),
            }
        }
    }
}

pub fn parse_json(s: &str) -> Result<JsonValue, String> {
    let mut p = Parser::new(s);
    let v = p.parse_val(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err("trailing characters after JSON root".to_string());
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_and_compact_size_encoding() {
        assert_eq!(base64_encode(b"tensor"), "dGVuc29y");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");

        let mut buf = Vec::new();
        write_compact_size(1, &mut buf);
        assert_eq!(buf, vec![1]);
        buf.clear();
        write_compact_size(253, &mut buf);
        assert_eq!(buf, vec![0xFD, 0xFD, 0x00]);
        buf.clear();
        write_compact_size(70_000, &mut buf);
        assert_eq!(buf, vec![0xFE, 0x70, 0x11, 0x01, 0x00]);
    }

    #[test]
    fn chunked_http_response_decoding() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n9\r\n{\"result\"\r\n7\r\n:12345}\r\n0\r\n\r\n";
        let body = extract_http_body(raw).unwrap();
        assert_eq!(std::str::from_utf8(&body).unwrap(), "{\"result\":12345}");
    }

    #[test]
    fn parse_getblocktemplate_and_assemble_canonical_116b_block() {
        let prev_disp = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        let merkle_disp = "aa000000000000000000000000000000000000000000000000000000000000bb";
        let commit_disp = "cc000000000000000000000000000000000000000000000000000000000000dd";

        let json = format!(
            r#"{{
              "version": 1,
              "previousblockhash": "{prev_disp}",
              "blockcommitmentshash": "{commit_disp}",
              "defaultroots": {{
                "merkleroot": "{merkle_disp}",
                "blockcommitmentshash": "{commit_disp}"
              }},
              "transactions": [
                {{"data": "deadbeef", "hash": "00"}}
              ],
              "coinbasetxn": {{"data": "01020304", "hash": "11"}},
              "longpollid": "lp-1",
              "curtime": 1797724815,
              "bits": "200f0f0f",
              "height": 1
            }}"#
        );

        let val = parse_json(&json).unwrap();
        let tpl = parse_block_template_value(&val).unwrap();
        assert_eq!(tpl.height, 1);
        assert_eq!(tpl.version, 1);
        assert_eq!(tpl.cur_time, 1_797_724_815);
        assert_eq!(tpl.bits, 0x200f_0f0f);
        assert_eq!(tpl.prev_block_id[0], 0x1f);
        assert_eq!(tpl.prev_block_id[31], 0x00);
        assert_eq!(tpl.merkle_root[0], 0xbb);
        assert_eq!(tpl.merkle_root[31], 0xaa);
        assert_eq!(tpl.block_commitments[0], 0xdd);
        assert_eq!(tpl.block_commitments[31], 0xcc);
        assert_eq!(tpl.approx_difficulty(), 17);

        let nonce = 0x0001_0000_0000_002au64;
        let block_bytes = tpl.assemble_block_bytes(nonce);
        assert_eq!(block_bytes.len(), 116 + 1 + 4 + 4);
        assert_eq!(&block_bytes[116..], &[2u8, 0x01, 0x02, 0x03, 0x04, 0xde, 0xad, 0xbe, 0xef]);

        let decoded_hdr = TensorHashHeader::from_canonical_bytes(&block_bytes[..116]).unwrap();
        assert_eq!(decoded_hdr.nonce, nonce);
        assert_eq!(decoded_hdr.bits, 0x200f_0f0f);
    }

    #[test]
    fn submit_block_outcome_parsing() {
        assert_eq!(parse_submit_outcome(&JsonValue::Null), SubmitOutcome::Accepted);
        assert_eq!(
            parse_submit_outcome(&JsonValue::Str("duplicate".into())),
            SubmitOutcome::Duplicate
        );
        assert_eq!(
            parse_submit_outcome(&JsonValue::Str("inconclusive".into())),
            SubmitOutcome::Inconclusive
        );
        assert_eq!(
            parse_submit_outcome(&JsonValue::Str("rejected".into())),
            SubmitOutcome::Rejected("rejected".into())
        );
    }
}
