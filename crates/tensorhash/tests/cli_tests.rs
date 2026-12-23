use std::collections::BTreeMap;
use std::process::{Command, Output};

const EVAL_VECTORS: &str = include_str!("../../../test-vectors/tensorhash_v1_vectors.json");
const HEADER_VECTORS: &str = include_str!("../../../test-vectors/asert_header_v1_2_vectors.json");

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tensorhash_cli"))
        .args(args)
        .output()
        .expect("start tensorhash_cli")
}

// The checked-in fixtures use one field per line; retain each JSON value's
// literal representation to compare every field without a new test dependency.
fn fields(object: &str) -> BTreeMap<&str, &str> {
    object
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"'))
        .map(|line| {
            let (key, value) = line.split_once("\": ").expect("fixture field");
            (key, value.trim_end_matches(','))
        })
        .collect()
}

fn cases<'a>(source: &'a str, key: &str) -> impl Iterator<Item = BTreeMap<&'a str, &'a str>> {
    let marker = format!("  \"{key}\": [\n");
    let (_, tail) = source.split_once(&marker).expect("fixture array");
    let (body, _) = tail.split_once("\n  ]").expect("fixture array terminator");
    body.split("    {\n")
        .filter(|object| !object.is_empty())
        .map(fields)
}

fn string(literal: &str) -> &str {
    literal
        .strip_prefix('"')
        .unwrap()
        .strip_suffix('"')
        .unwrap()
}

#[test]
fn eval_all_golden_vectors_with_decimal_and_hex_nonce() {
    let mut count = 0;
    let mut mainnet = 0;
    for v in cases(EVAL_VECTORS, "vectors") {
        count += 1;
        mainnet += usize::from(v["profile"] == "\"MAINNET\"");
        let profile = string(v["profile"]).to_ascii_lowercase();
        let header = string(v["header_hash_hex"]).to_ascii_uppercase();
        let nonce: u64 = v["nonce"].parse().unwrap();
        let hex_nonce = format!("0x{nonce:016x}");
        let mut first = None;
        for nonce_arg in [v["nonce"], &hex_nonce] {
            let out = cli(&["--eval", &profile, v["height"], &header, nonce_arg]);
            assert_eq!(out.status.code(), Some(0), "{}: {:?}", v["id"], out);
            assert!(out.stderr.is_empty(), "{}: {:?}", v["id"], out);
            let text = std::str::from_utf8(&out.stdout).unwrap();
            assert!(text.starts_with("{\n") && text.ends_with("\n}\n"));
            let got = fields(text);
            assert_eq!(got.len(), 10, "{}", v["id"]);
            for key in [
                "profile",
                "height",
                "epoch",
                "epoch_seed_hex",
                "header_hash_hex",
                "nonce",
                "batch_id",
                "selected_indices",
                "pow_hash_hex",
            ] {
                assert_eq!(got[key], v[key], "{}: {key}", v["id"]);
            }
            assert_eq!(string(got["nonce_hex"]), hex_nonce);
            if let Some(previous) = first.as_ref() {
                assert_eq!(
                    previous, &out.stdout,
                    "{}: nonce spelling changed stdout",
                    v["id"]
                );
            } else {
                first = Some(out.stdout);
            }
        }
    }
    assert_eq!((count, mainnet), (9, 4));
}

#[test]
fn verify_header_decodes_fixture_and_reports_target_result() {
    for (id, height, expected_code) in [("hdr_genesis_v1_2", "0", 0), ("hdr_min_target_1", "1", 1)]
    {
        let fixture = cases(HEADER_VECTORS, "header_cases")
            .find(|v| string(v["id"]) == id)
            .unwrap();
        let out = cli(&[
            "--verify-header",
            "MAINnet",
            height,
            string(fixture["canonical_hex"]),
        ]);
        assert_eq!(out.status.code(), Some(expected_code), "{id}: {out:?}");
        assert!(out.stderr.is_empty());
        let stdout = std::str::from_utf8(&out.stdout).unwrap();
        let got = fields(stdout);
        assert_eq!(got.len(), 13);
        assert_eq!(got["profile"], "\"MAINNET\"");
        assert_eq!(got["height"], height);
        assert_eq!(got["epoch"], "0");
        for key in [
            "version",
            "time",
            "bits_hex",
            "nonce",
            "header_hash_hex",
            "block_id_hex",
            "target_le_hex",
        ] {
            assert_eq!(got[key], fixture[key], "{id}: {key}");
        }
        let block_id = string(fixture["block_id_hex"]);
        let display: String = (0..64)
            .step_by(2)
            .rev()
            .map(|i| &block_id[i..i + 2])
            .collect();
        assert_eq!(string(got["block_id_display_hex"]), display);
        let pow_hash = string(got["pow_hash_hex"]);
        assert_eq!(pow_hash.len(), 64);
        assert!(pow_hash.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            got["meets_target"],
            if expected_code == 0 { "true" } else { "false" }
        );
    }
}

fn invalid(args: &[&str], diagnostic: &str) {
    let out = cli(args);
    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(diagnostic),
        "{out:?}"
    );
}

#[test]
fn verify_header_rejects_invalid_encoding_before_pow() {
    let fixture = cases(HEADER_VECTORS, "header_cases").next().unwrap();
    let header = string(fixture["canonical_hex"]);
    invalid(
        &["--verify-header", "MAINNET", "0", &header[..230]],
        "232 hex",
    );
    let mut wrong_version = header.to_owned();
    wrong_version.replace_range(..8, "02000000");
    invalid(
        &["--verify-header", "MAINNET", "0", &wrong_version],
        "unsupported header version: 2",
    );
    // Numerically valid target (1), but compact encoding has a redundant exponent.
    let mut wrong_bits = header.to_owned();
    wrong_bits.replace_range(208..216, "00010002");
    invalid(
        &["--verify-header", "MAINNET", "0", &wrong_bits],
        "non-canonical compact bits: 0x02000100",
    );
}

#[test]
fn eval_rejects_invalid_args_and_help_lists_commands() {
    let hash = "a9".repeat(32);
    invalid(&["--eval", "MAINNET", "0", &hash], "usage");
    invalid(&["--eval", "TESTNET", "0", &hash, "1"], "profile");
    for height in ["-1", "+1", "0x1", "18446744073709551616"] {
        invalid(&["--eval", "TINY", height, &hash, "0"], "height");
    }
    invalid(&["--eval", "TINY", "0", &hash[..63], "0"], "64 hex");
    invalid(&["--eval", "TINY", "0", &"é".repeat(32), "0"], "64 hex");
    for nonce in [
        "-1",
        "+1",
        "0x",
        "0x+1",
        "0x10000000000000000",
        "18446744073709551616",
    ] {
        invalid(&["--eval", "TINY", "0", &hash, nonce], "nonce");
    }
    let out = cli(&["--help"]);
    assert!(out.status.success());
    let text = std::str::from_utf8(&out.stdout).unwrap();
    assert!(text.contains("--eval") && text.contains("--verify-header"));
}
