use std::collections::HashMap;
use std::env;
use std::fs;
use std::hint::black_box;
use std::time::Instant;
use tensorhash::asert::{next_difficulty_asert, AsertAnchor, MAX_ASERT_DIFFICULTY};
use tensorhash::header::{
    compact_to_target_canonical, difficulty_to_compact, TensorHashHeader, CANONICAL_HEADER_BYTES,
    HEADER_VERSION_V1,
};
use tensorhash::{activate_i32_to_i8, meets_target, EpochDataset, LightCache, Params};

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0F) as usize] as char);
    }
    out
}

fn i8_slice_as_u8(slice: &[i8]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(slice.as_ptr() as *const u8, slice.len()) }
}

fn blake3_hex_i8(slice: &[i8]) -> String {
    to_hex(blake3::hash(i8_slice_as_u8(slice)).as_bytes())
}

fn header_from_label(label: &str) -> [u8; 32] {
    *blake3::hash(label.as_bytes()).as_bytes()
}

fn gen_vectors(path: &str) {
    let mut entries: Vec<String> = Vec::new();

    // 5 TINY vectors spanning epochs, headers, anchor & non-anchor slots, and u64::MAX boundary
    let tiny_cases: &[(&str, u64, [u8; 32], u64)] = &[
        ("tiny_genesis_0", 0, [0u8; 32], 0),
        ("tiny_genesis_15", 0, [0u8; 32], 15),
        ("tiny_batch_boundary_16", 0, [0u8; 32], 16),
        (
            "tiny_epoch1_h17",
            17,
            header_from_label("tiny-header-17"),
            12345,
        ),
        (
            "tiny_epoch5_h95",
            95,
            header_from_label("tiny-header-95"),
            u64::MAX - 7,
        ),
    ];

    for &(id, height, header_hash, nonce) in tiny_cases {
        let epoch = Params::TINY.epoch_from_height(height);
        let lc = LightCache::generate(Params::TINY, epoch);
        let trace = lc.eval_trace(height, &header_hash, nonce);
        let ds = EpochDataset::from_light_cache(&lc);
        let cached = ds.eval_cached(height, &header_hash, nonce);
        assert_eq!(trace.pow_hash, cached, "cached != light_cache for {id}");

        let x0_prefix = to_hex(&i8_slice_as_u8(&trace.x0)[..16]);
        let xr_prefix = to_hex(&i8_slice_as_u8(&trace.xr)[..16]);
        let indices_json = trace
            .selected_indices
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", ");

        entries.push(format!(
            concat!(
                "    {{\n",
                "      \"id\": \"{}\",\n",
                "      \"profile\": \"TINY\",\n",
                "      \"height\": {},\n",
                "      \"header_hash_hex\": \"{}\",\n",
                "      \"nonce\": {},\n",
                "      \"epoch\": {},\n",
                "      \"epoch_seed_hex\": \"{}\",\n",
                "      \"batch_id\": {},\n",
                "      \"selected_indices\": [{}],\n",
                "      \"x0_blake3_hex\": \"{}\",\n",
                "      \"xr_blake3_hex\": \"{}\",\n",
                "      \"x0_first16_hex\": \"{}\",\n",
                "      \"xr_first16_hex\": \"{}\",\n",
                "      \"pow_hash_hex\": \"{}\"\n",
                "    }}"
            ),
            id,
            height,
            to_hex(&header_hash),
            nonce,
            trace.epoch,
            to_hex(&trace.epoch_seed),
            trace.batch_id,
            indices_json,
            blake3_hex_i8(&trace.x0),
            blake3_hex_i8(&trace.xr),
            x0_prefix,
            xr_prefix,
            to_hex(&trace.pow_hash),
        ));
    }

    // 4 MAINNET vectors: anchor (0), non-anchor batch boundary (511 -> 512), and Epoch 1 (height 16384)
    let mainnet_cases: &[(&str, u64, [u8; 32], u64)] = &[
        ("mainnet_genesis_0", 0, [0u8; 32], 0),
        (
            "mainnet_batch_boundary_511",
            42,
            header_from_label("mainnet-header-42"),
            511,
        ),
        (
            "mainnet_batch_boundary_512",
            42,
            header_from_label("mainnet-header-42"),
            512,
        ),
        (
            "mainnet_epoch1_h16384",
            16_384,
            header_from_label("mainnet-header-16384"),
            987_654_321,
        ),
    ];

    let mut lc_map: HashMap<u64, LightCache> = HashMap::new();
    for &(id, height, header_hash, nonce) in mainnet_cases {
        let epoch = Params::MAINNET.epoch_from_height(height);
        let lc = lc_map
            .entry(epoch)
            .or_insert_with(|| LightCache::generate(Params::MAINNET, epoch));
        let trace = lc.eval_trace(height, &header_hash, nonce);
        let indices_json = trace
            .selected_indices
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", ");

        entries.push(format!(
            concat!(
                "    {{\n",
                "      \"id\": \"{}\",\n",
                "      \"profile\": \"MAINNET\",\n",
                "      \"height\": {},\n",
                "      \"header_hash_hex\": \"{}\",\n",
                "      \"nonce\": {},\n",
                "      \"epoch\": {},\n",
                "      \"epoch_seed_hex\": \"{}\",\n",
                "      \"batch_id\": {},\n",
                "      \"selected_indices\": [{}],\n",
                "      \"x0_blake3_hex\": \"{}\",\n",
                "      \"xr_blake3_hex\": \"{}\",\n",
                "      \"pow_hash_hex\": \"{}\"\n",
                "    }}"
            ),
            id,
            height,
            to_hex(&header_hash),
            nonce,
            trace.epoch,
            to_hex(&trace.epoch_seed),
            trace.batch_id,
            indices_json,
            blake3_hex_i8(&trace.x0),
            blake3_hex_i8(&trace.xr),
            to_hex(&trace.pow_hash),
        ));
    }

    let act_inputs: &[i32] = &[
        0,
        1,
        -1,
        1023,
        1024,
        -1024,
        -1025,
        260096,
        -260096,
        16_777_216,
        -16_777_216,
    ];
    let act_entries: Vec<String> = act_inputs
        .iter()
        .map(|&acc| {
            let out = activate_i32_to_i8(&Params::MAINNET, acc);
            format!("    {{\"acc\": {}, \"out_i8\": {}}}", acc, out)
        })
        .collect();

    let json = format!(
        "{{\n  \"spec_version\": \"TensorHash-v1.2\",\n  \"activation_mainnet_cases\": [\n{}\n  ],\n  \"vectors\": [\n{}\n  ]\n}}\n",
        act_entries.join(",\n"),
        entries.join(",\n")
    );

    fs::write(path, json).expect("failed to write test vectors");
    println!("Wrote {} v1.2 vectors to {}", entries.len(), path);
}

fn run_bench() {
    let params = Params::MAINNET;
    let header = header_from_label("bench-header-mainnet-v1.2");

    // 1. 64 MiB LightCache parallel build time
    let t_lc = Instant::now();
    let lc = LightCache::generate(params, 0);
    let lc_ms = t_lc.elapsed().as_secs_f64() * 1000.0;

    // 2. Single 1 MiB matrix expansion from 64 MiB LightCache (K_MIX=128)
    let mut mat = vec![0i8; params.matrix_elems()];
    let mat_iters = 10u32;
    let t_mat = Instant::now();
    for i in 0..mat_iters {
        lc.expand_matrix_into(i, &mut mat);
        black_box(&mat);
    }
    let mat_ms = t_mat.elapsed().as_secs_f64() * 1000.0 / mat_iters as f64;

    // 3. Full 2 GiB EpochDataset parallel build from LightCache
    let t_ds = Instant::now();
    let ds = EpochDataset::from_light_cache(&lc);
    let ds_ms = t_ds.elapsed().as_secs_f64() * 1000.0;

    // 4. Light-Cache verification (no 2 GiB DAG, avg / 5 runs)
    let light_iters = 5u64;
    let t_light = Instant::now();
    let mut xor_l = 0u8;
    for i in 0..light_iters {
        let h = lc.eval(0, &header, i * 512 + 7);
        xor_l ^= h[0];
    }
    let light_ms = t_light.elapsed().as_secs_f64() * 1000.0 / light_iters as f64;

    // 5. Full-node cached verification: anchor nonce (1-vec) vs non-anchor nonce (2-vec shared-W)
    let cached_iters = 200u64;
    let t_c1 = Instant::now();
    let mut xor_c1 = 0u8;
    for i in 0..cached_iters {
        let h = ds.eval_cached(0, &header, i * 512);
        xor_c1 ^= h[0];
    }
    let cached_anchor_ms = t_c1.elapsed().as_secs_f64() * 1000.0 / cached_iters as f64;

    let t_c2 = Instant::now();
    let mut xor_c2 = 0u8;
    for i in 0..cached_iters {
        let h = ds.eval_cached(0, &header, i * 512 + ((i & 7) + 1));
        xor_c2 ^= h[0];
    }
    let cached_pair_ms = t_c2.elapsed().as_secs_f64() * 1000.0 / cached_iters as f64;

    // Cross-check LightCache == EpochDataset on both anchor (0) and non-anchor (511)
    assert_eq!(ds.eval_cached(0, &header, 0), lc.eval(0, &header, 0));
    assert_eq!(ds.eval_cached(0, &header, 511), lc.eval(0, &header, 511));

    println!(
        "=== TensorHash v1.2 MAINNET (D=1024, R=8, B=512, E=2 GiB, LC=64 MiB, K_MIX={}) CPU Benchmark ===",
        params.k_mix
    );
    println!("64 MiB LightCache (parallel):    {:.1} ms", lc_ms);
    println!("1 MiB matrix expand (1-core):    {:.3} ms", mat_ms);
    println!("2 GiB EpochDataset (parallel):   {:.1} ms", ds_ms);
    println!(
        "LightCache eval (avg / 5 runs):  {:.2} ms/nonce (chk=0x{:02x})",
        light_ms, xor_l
    );
    println!(
        "Cached eval anchor (1-vec):      {:.3} ms/nonce (chk=0x{:02x})",
        cached_anchor_ms, xor_c1
    );
    println!(
        "Cached eval non-anchor (2-vec):  {:.3} ms/nonce (chk=0x{:02x})",
        cached_pair_ms, xor_c2
    );
}

fn gen_m04_vectors(path: &str) {
    // 1) Comprehensive integer ASERT (aserti3-2d) cross-validation cases
    //    (id, anchor_h, anchor_t, anchor_d, prev_h, prev_t, target_spacing, halflife)
    let asert_specs: &[(&str, u64, i64, u128, u64, i64, i64, i64)] = &[
        (
            "ideal_step_0",
            100,
            1_700_000_000,
            1_000_000,
            100,
            1_700_000_000,
            15,
            1800,
        ),
        (
            "ideal_step_1000",
            100,
            1_700_000_000,
            1_000_000,
            1_100,
            1_700_015_000,
            15,
            1800,
        ),
        (
            "ideal_step_100k",
            0,
            1_797_750_000,
            123_456_789,
            100_000,
            1_799_250_000,
            15,
            1800,
        ),
        (
            "exact_plus_1_halflife",
            0,
            10_000,
            1_000_000,
            120,
            10_000,
            15,
            1800,
        ),
        (
            "exact_minus_1_halflife",
            0,
            10_000,
            1_000_000,
            0,
            11_800,
            15,
            1800,
        ),
        (
            "exact_plus_2_halflife",
            0,
            10_000,
            1_000_000,
            240,
            10_000,
            15,
            1800,
        ),
        (
            "exact_minus_2_halflife",
            0,
            10_000,
            1_000_000,
            0,
            13_600,
            15,
            1800,
        ),
        (
            "plus_half_halflife",
            0,
            10_000,
            1_000_000,
            60,
            10_000,
            15,
            1800,
        ),
        (
            "minus_half_halflife",
            0,
            10_000,
            1_000_000,
            0,
            10_900,
            15,
            1800,
        ),
        (
            "neg_exp_minus_1s",
            50,
            1_700_000_000,
            50_000_000,
            50,
            1_700_000_001,
            15,
            1800,
        ),
        (
            "neg_exp_minus_15s",
            50,
            1_700_000_000,
            50_000_000,
            50,
            1_700_000_015,
            15,
            1800,
        ),
        (
            "neg_exp_minus_1799s",
            50,
            1_700_000_000,
            50_000_000,
            50,
            1_700_001_799,
            15,
            1800,
        ),
        (
            "neg_exp_minus_1801s",
            50,
            1_700_000_000,
            50_000_000,
            50,
            1_700_001_801,
            15,
            1800,
        ),
        (
            "pos_exp_plus_1s",
            50,
            1_700_000_000,
            50_000_000,
            51,
            1_700_000_014,
            15,
            1800,
        ),
        (
            "pos_exp_plus_1799s",
            50,
            1_700_000_000,
            50_000_000,
            170,
            1_700_000_001,
            15,
            1800,
        ),
        (
            "pos_exp_plus_1801s",
            50,
            1_700_000_000,
            50_000_000,
            171,
            1_700_000_014,
            15,
            1800,
        ),
        (
            "warp_plus_60s",
            0,
            1_700_000_000,
            10_000_000,
            100,
            1_700_001_560,
            15,
            1800,
        ),
        (
            "warp_minus_30s",
            0,
            1_700_000_000,
            10_000_000,
            100,
            1_700_001_470,
            15,
            1800,
        ),
        (
            "tau_900s_fast_burst",
            0,
            1_700_000_000,
            25_000_000,
            200,
            1_700_001_234,
            15,
            900,
        ),
        (
            "tau_3600s_slow_stall",
            0,
            1_700_000_000,
            25_000_000,
            10,
            1_700_005_432,
            15,
            3600,
        ),
        (
            "large_u128_anchor_up",
            1_000,
            1_797_750_000,
            1u128 << 80,
            1_350,
            1_797_751_000,
            15,
            1800,
        ),
        (
            "large_u128_anchor_down",
            1_000,
            1_797_750_000,
            1u128 << 80,
            1_005,
            1_797_760_000,
            15,
            1800,
        ),
        (
            "extreme_stall_floor_1",
            0,
            0,
            10_000_000,
            0,
            10_000_000,
            15,
            1800,
        ),
        (
            "extreme_burst_clamp_max",
            0,
            0,
            10_000_000,
            10_000_000,
            0,
            15,
            1800,
        ),
        (
            "max_anchor_downshift",
            0,
            0,
            MAX_ASERT_DIFFICULTY,
            0,
            3_600,
            15,
            1800,
        ),
    ];

    let mut asert_entries = Vec::with_capacity(asert_specs.len());
    for &(id, ah, at, ad, ph, pt, spacing, halflife) in asert_specs {
        let anchor = AsertAnchor {
            height: ah,
            timestamp: at,
            difficulty: ad,
        };
        let next_d = next_difficulty_asert(anchor, ph, pt, spacing, halflife);
        let bits = difficulty_to_compact(next_d);
        let target =
            compact_to_target_canonical(bits).expect("difficulty_to_compact must be canonical");
        asert_entries.push(format!(
            concat!(
                "    {{\n",
                "      \"id\": \"{}\",\n",
                "      \"anchor_height\": {},\n",
                "      \"anchor_timestamp\": {},\n",
                "      \"anchor_difficulty\": {},\n",
                "      \"prev_height\": {},\n",
                "      \"prev_timestamp\": {},\n",
                "      \"target_spacing\": {},\n",
                "      \"halflife\": {},\n",
                "      \"next_difficulty\": {},\n",
                "      \"compact_bits\": \"0x{:08x}\",\n",
                "      \"compact_target_le_hex\": \"{}\"\n",
                "    }}"
            ),
            id,
            ah,
            at,
            ad,
            ph,
            pt,
            spacing,
            halflife,
            next_d,
            bits,
            to_hex(&target),
        ));
    }

    // 2) Canonical 116-byte Block Header golden vectors
    let headers: &[(&str, TensorHashHeader)] = &[
        (
            "hdr_genesis_v1_2",
            TensorHashHeader {
                version: HEADER_VERSION_V1,
                prev_block_id: [0u8; 32],
                merkle_root: header_from_label("tnc-genesis-merkle"),
                block_commitments: header_from_label("tnc-genesis-commitments"),
                time: 1_797_750_000,
                bits: 0x2100_ffff,
                nonce: 0,
            },
        ),
        (
            "hdr_testnet0_block1",
            TensorHashHeader {
                version: HEADER_VERSION_V1,
                prev_block_id: header_from_label("tnc-prev-0"),
                merkle_root: header_from_label("tnc-merkle-1"),
                block_commitments: header_from_label("tnc-commitments-1"),
                time: 1_797_750_015,
                bits: 0x1d00_ffff,
                nonce: 511,
            },
        ),
        (
            "hdr_batch_boundary_512",
            TensorHashHeader {
                version: HEADER_VERSION_V1,
                prev_block_id: header_from_label("tnc-prev-42"),
                merkle_root: header_from_label("tnc-merkle-42"),
                block_commitments: header_from_label("tnc-commitments-42"),
                time: 1_797_750_630,
                bits: 0x207f_ffff,
                nonce: 512,
            },
        ),
        (
            "hdr_small_target_sign_shift",
            TensorHashHeader {
                version: HEADER_VERSION_V1,
                prev_block_id: header_from_label("tnc-prev-small"),
                merkle_root: header_from_label("tnc-merkle-small"),
                block_commitments: header_from_label("tnc-commitments-small"),
                time: 1_797_800_000,
                bits: 0x0200_8000,
                nonce: u64::MAX - 7,
            },
        ),
        (
            "hdr_min_target_1",
            TensorHashHeader {
                version: HEADER_VERSION_V1,
                prev_block_id: header_from_label("tnc-prev-min"),
                merkle_root: header_from_label("tnc-merkle-min"),
                block_commitments: header_from_label("tnc-commitments-min"),
                time: 1_797_900_000,
                bits: 0x0101_0000,
                nonce: 987_654_321_012_345,
            },
        ),
    ];

    let mut hdr_entries = Vec::with_capacity(headers.len());
    for &(id, hdr) in headers {
        let canonical = hdr.to_canonical_bytes();
        let decoded = TensorHashHeader::from_canonical_bytes(&canonical).expect("roundtrip");
        assert_eq!(decoded, hdr);
        let hh = hdr.header_hash();
        let bid = hdr.block_id();
        let target = hdr.target_le().expect("valid bits");
        hdr_entries.push(format!(
            concat!(
                "    {{\n",
                "      \"id\": \"{}\",\n",
                "      \"version\": {},\n",
                "      \"prev_block_id_hex\": \"{}\",\n",
                "      \"merkle_root_hex\": \"{}\",\n",
                "      \"block_commitments_hex\": \"{}\",\n",
                "      \"time\": {},\n",
                "      \"bits_hex\": \"0x{:08x}\",\n",
                "      \"nonce\": {},\n",
                "      \"canonical_hex\": \"{}\",\n",
                "      \"header_hash_hex\": \"{}\",\n",
                "      \"block_id_hex\": \"{}\",\n",
                "      \"target_le_hex\": \"{}\"\n",
                "    }}"
            ),
            id,
            hdr.version,
            to_hex(&hdr.prev_block_id),
            to_hex(&hdr.merkle_root),
            to_hex(&hdr.block_commitments),
            hdr.time,
            hdr.bits,
            hdr.nonce,
            to_hex(&canonical),
            to_hex(&hh),
            to_hex(&bid),
            to_hex(&target),
        ));
    }

    let invalid_bits: &[u32] = &[
        0x0000_0000,
        0x1d00_0000,
        0x0180_0000,
        0x1d80_ffff,
        0x0101_0001,
        0x0200_0100,
        0x0400_0001,
        0x2101_0000,
        0x2200_0001,
    ];
    for &b in invalid_bits {
        assert!(
            compact_to_target_canonical(b).is_err(),
            "Rust unexpectedly accepted invalid bits 0x{b:08x}"
        );
    }
    let bad_bits_json: Vec<String> = invalid_bits
        .iter()
        .map(|b| format!("\"0x{b:08x}\""))
        .collect();

    let json = format!(
        "{{\n  \"spec_version\": \"TensorCash-M0.4-v1.2\",\n  \"asert_cases\": [\n{}\n  ],\n  \"header_cases\": [\n{}\n  ],\n  \"invalid_compact_bits\": [{}]\n}}\n",
        asert_entries.join(",\n"),
        hdr_entries.join(",\n"),
        bad_bits_json.join(", ")
    );

    fs::write(path, json).expect("failed to write M0.4 vectors");
    println!(
        "Wrote {} ASERT + {} Header + {} invalid-bits M0.4 vectors to {}",
        asert_entries.len(),
        hdr_entries.len(),
        invalid_bits.len(),
        path
    );
}

fn decode_hex<const N: usize>(value: &str, field: &str) -> Result<[u8; N], String> {
    fn nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    if value.len() != 2 * N || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{field} must be exactly {} hex characters", 2 * N));
    }
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(value.as_bytes().chunks_exact(2)) {
        *byte = (nibble(pair[0]).unwrap() << 4) | nibble(pair[1]).unwrap();
    }
    Ok(bytes)
}

fn decimal_u64(value: &str) -> Option<u64> {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        value.parse().ok()
    } else {
        None
    }
}

fn parse_eval_context(profile: &str, height: &str) -> Result<(&'static str, Params, u64), String> {
    let (name, params) = if profile.eq_ignore_ascii_case("MAINNET") {
        ("MAINNET", Params::MAINNET)
    } else if profile.eq_ignore_ascii_case("TINY") {
        ("TINY", Params::TINY)
    } else {
        return Err("profile must be MAINNET or TINY".into());
    };
    let height = decimal_u64(height).ok_or("height must be a decimal u64")?;
    Ok((name, params, height))
}

fn parse_nonce(value: &str) -> Result<u64, String> {
    let nonce = match value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        Some(hex) if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) => {
            u64::from_str_radix(hex, 16).ok()
        }
        Some(_) => None,
        None => decimal_u64(value),
    };
    nonce.ok_or_else(|| "nonce must be a decimal u64 or 0x-prefixed hex u64".into())
}

fn eval_once(profile: &str, height: &str, hash: &str, nonce: &str) -> Result<i32, String> {
    let (profile, params, height) = parse_eval_context(profile, height)?;
    let header_hash = decode_hex::<32>(hash, "header_hash_hex")?;
    let nonce = parse_nonce(nonce)?;
    let epoch = params.epoch_from_height(height);
    let trace = LightCache::generate(params, epoch).eval_trace(height, &header_hash, nonce);
    // Profile is an allowlisted literal; all other fields are numbers or encoded bytes.
    println!(
        concat!(
            "{{\n  \"profile\": \"{}\",\n  \"height\": {},\n  \"epoch\": {},\n",
            "  \"epoch_seed_hex\": \"{}\",\n  \"header_hash_hex\": \"{}\",\n",
            "  \"nonce\": {},\n  \"nonce_hex\": \"0x{:016x}\",\n  \"batch_id\": {},\n",
            "  \"selected_indices\": {:?},\n  \"pow_hash_hex\": \"{}\"\n}}"
        ),
        profile,
        height,
        trace.epoch,
        to_hex(&trace.epoch_seed),
        to_hex(&header_hash),
        nonce,
        nonce,
        trace.batch_id,
        trace.selected_indices,
        to_hex(&trace.pow_hash),
    );
    Ok(0)
}

fn verify_header_once(profile: &str, height: &str, header: &str) -> Result<i32, String> {
    let (profile, params, height) = parse_eval_context(profile, height)?;
    let canonical = decode_hex::<CANONICAL_HEADER_BYTES>(header, "header_116b_hex")?;
    let header = TensorHashHeader::from_canonical_bytes(&canonical).map_err(|e| e.to_string())?;
    let target = header.target_le().map_err(|e| e.to_string())?;
    let header_hash = header.header_hash();
    let block_id = header.block_id();
    let mut block_id_display = block_id;
    block_id_display.reverse();
    let epoch = params.epoch_from_height(height);
    let pow_hash = LightCache::generate(params, epoch).eval(height, &header_hash, header.nonce);
    let valid = meets_target(&pow_hash, &target);
    println!(
        concat!(
            "{{\n  \"profile\": \"{}\",\n  \"height\": {},\n  \"epoch\": {},\n",
            "  \"version\": {},\n  \"time\": {},\n  \"bits_hex\": \"0x{:08x}\",\n  \"nonce\": {},\n",
            "  \"header_hash_hex\": \"{}\",\n  \"block_id_hex\": \"{}\",\n  \"block_id_display_hex\": \"{}\",\n",
            "  \"target_le_hex\": \"{}\",\n  \"pow_hash_hex\": \"{}\",\n  \"meets_target\": {}\n}}"
        ),
        profile, height, epoch, header.version, header.time, header.bits, header.nonce,
        to_hex(&header_hash), to_hex(&block_id), to_hex(&block_id_display), to_hex(&target),
        to_hex(&pow_hash), valid,
    );
    Ok(i32::from(!valid))
}

const EVAL_USAGE: &str = "tensorhash_cli --eval <MAINNET|TINY> <height> <header_hash_hex> <nonce>";
const VERIFY_USAGE: &str =
    "tensorhash_cli --verify-header <MAINNET|TINY> <height> <header_116b_hex>";

fn main() {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string().unwrap_or_else(|_| {
                eprintln!("tensorhash_cli: arguments must be valid UTF-8");
                std::process::exit(2);
            })
        })
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["--eval", profile, height, hash, nonce] => eval_once(profile, height, hash, nonce),
        ["--verify-header", profile, height, header] => verify_header_once(profile, height, header),
        ["--eval", ..] => Err(format!("usage: {EVAL_USAGE}")),
        ["--verify-header", ..] => Err(format!("usage: {VERIFY_USAGE}")),
        ["--gen-vectors", path, ..] => {
            gen_vectors(path);
            Ok(0)
        }
        ["--gen-m04-vectors", path, ..] => {
            gen_m04_vectors(path);
            Ok(0)
        }
        ["--bench", ..] => {
            run_bench();
            Ok(0)
        }
        ["--help"] | ["-h"] => {
            println!(
                concat!(
                "Usage:\n  {}\n  {}\n  tensorhash_cli --gen-vectors <output.json>\n",
                "  tensorhash_cli --gen-m04-vectors <output.json>\n  tensorhash_cli --bench\n\n",
                "Nonce: decimal or 0x-prefixed hex u64.\n",
                "Header exit codes: 0 = meets target, 1 = above target, 2 = invalid input."
            ),
                EVAL_USAGE, VERIFY_USAGE
            );
            Ok(0)
        }
        _ => Err("unknown or incomplete command; see --help".into()),
    };
    match result {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("tensorhash_cli: {error}");
            std::process::exit(2);
        }
    }
}
