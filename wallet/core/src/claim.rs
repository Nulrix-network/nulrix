//! Versioned proof of control of a Testnet-0 transparent address, not a payout authorization.
use crate::{Result, TensorCashNetwork, ironwood, key, recipient};
use secp256k1::{Message, PublicKey, Secp256k1, ecdsa::Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zcash_address::{
    ToAddress, ZcashAddress,
    unified::{self, Container, Encoding},
};
use zcash_protocol::consensus::NetworkType;
use zcash_transparent::address::TransparentAddress;

const VERSION: u8 = 1;
const MAX_RECEIPT_BYTES: usize = 4 * 1024;

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimReceipt {
    pub version: u8,
    pub testnet_address: String,
    pub mainnet_address: String,
    pub snapshot_sha256: String,
    pub pubkey_hex: String,
    pub signature_hex: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct VerifiedClaim {
    pub valid: bool,
    pub version: u8,
    pub testnet_address: String,
    pub mainnet_address: String,
    pub mainnet_address_kind: &'static str,
    pub snapshot_sha256: String,
}

fn lowercase_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_snapshot(value: &str) -> Result<()> {
    if !lowercase_hex(value, 64) {
        return Err("Snapshot SHA-256 must be exactly 64 lowercase hex characters");
    }
    Ok(())
}

fn mainnet_kind(address: &str) -> Result<&'static str> {
    const MAIN: TensorCashNetwork = TensorCashNetwork::Mainnet;
    if let Ok(TransparentAddress::PublicKeyHash(hash)) = recipient(address, MAIN) {
        if address == ZcashAddress::from_transparent_p2pkh(NetworkType::Main, hash).to_string() {
            return Ok("p2pkh");
        }
        if address == ZcashAddress::from_tex(NetworkType::Main, hash).to_string() {
            return Ok("tex");
        }
    }
    if address.starts_with("u1") && ironwood::shielded_recipient(address, MAIN).is_ok() {
        let (_, _, ua) =
            unified::Address::decode(address).map_err(|_| "Invalid Mainnet payout address")?;
        // The transaction sender may select an Ironwood receiver from a mixed UA.
        // Claims require a shielded-only Ironwood UA, not a receiver selection policy.
        if matches!(ua.items().as_slice(), [unified::Receiver::Orchard(_)]) {
            return Ok("shielded");
        }
    }
    Err("Use a canonical Mainnet t1, tex1, or Ironwood-only u1 payout address")
}

fn testnet_address(public: &PublicKey) -> String {
    let TransparentAddress::PublicKeyHash(hash) = TransparentAddress::from_pubkey(public) else {
        unreachable!("a compressed key always maps to P2PKH")
    };
    ZcashAddress::from_transparent_p2pkh(NetworkType::Test, hash).to_string()
}

fn canonical_message(testnet: &str, mainnet: &str, snapshot: &str) -> String {
    format!(
        "Nulrix-Testnet0-Claim-v1\ntestnet_address:{testnet}\nmainnet_address:{mainnet}\nsnapshot_sha256:{snapshot}"
    )
}

fn claim_digest(testnet: &str, mainnet: &str, snapshot: &str) -> [u8; 32] {
    Sha256::digest(canonical_message(testnet, mainnet, snapshot).as_bytes()).into()
}

pub fn sign_testnet_claim(
    phrase: &str,
    index: u32,
    mainnet_address: &str,
    snapshot_sha256: &str,
) -> Result<ClaimReceipt> {
    mainnet_kind(mainnet_address)?;
    check_snapshot(snapshot_sha256)?;
    // Deliberately no network argument: the payout address and selected UI network
    // never control the private key derivation path used for a claim.
    let mut secret = key(phrase, TensorCashNetwork::Testnet0, index)?;
    let public = PublicKey::from_secret_key(&secret);
    let testnet_address = testnet_address(&public);
    let digest = Message::from_digest(claim_digest(
        &testnet_address,
        mainnet_address,
        snapshot_sha256,
    ));
    #[allow(deprecated)] // Pinned secp256k1 context API for the v1 signing contract.
    let signature = Secp256k1::new().sign_ecdsa(digest, &secret);
    secret.non_secure_erase();
    Ok(ClaimReceipt {
        version: VERSION,
        testnet_address,
        mainnet_address: mainnet_address.to_owned(),
        snapshot_sha256: snapshot_sha256.to_owned(),
        pubkey_hex: hex::encode(public.serialize()),
        signature_hex: hex::encode(signature.serialize_compact()),
    })
}

pub fn verify_testnet_claim(receipt_json: &str) -> Result<VerifiedClaim> {
    if receipt_json.len() > MAX_RECEIPT_BYTES {
        return Err("Claim JSON exceeds 4 KiB");
    }
    let receipt: ClaimReceipt =
        serde_json::from_str(receipt_json).map_err(|_| "Invalid claim JSON structure")?;
    if receipt.version != VERSION {
        return Err("Unsupported claim version");
    }
    check_snapshot(&receipt.snapshot_sha256)?;
    if !lowercase_hex(&receipt.pubkey_hex, 66) {
        return Err("Expected a compressed public key in lowercase hex");
    }
    if !lowercase_hex(&receipt.signature_hex, 128) {
        return Err("Expected a compact signature in lowercase hex");
    }
    let mut public_bytes = [0; 33];
    hex::decode_to_slice(&receipt.pubkey_hex, &mut public_bytes)
        .map_err(|_| "Invalid public key hex")?;
    let public = PublicKey::from_byte_array_compressed(public_bytes)
        .map_err(|_| "Invalid compressed public key")?;
    // Exact re-encoding also rejects wrong networks, TEX, and all aliases.
    if receipt.testnet_address != testnet_address(&public) {
        return Err("Testnet-0 P2PKH address does not match the public key");
    }
    let mainnet_address_kind = mainnet_kind(&receipt.mainnet_address)?;
    let mut signature_bytes = [0; 64];
    hex::decode_to_slice(&receipt.signature_hex, &mut signature_bytes)
        .map_err(|_| "Invalid signature hex")?;
    let signature =
        Signature::from_compact(&signature_bytes).map_err(|_| "Invalid compact signature")?;
    let digest = Message::from_digest(claim_digest(
        &receipt.testnet_address,
        &receipt.mainnet_address,
        &receipt.snapshot_sha256,
    ));
    // libsecp256k1 enforces low-S here. Do not normalize an incoming receipt.
    #[allow(deprecated)] // The pinned context API enforces low-S verification.
    Secp256k1::verification_only()
        .verify_ecdsa(digest, &signature, &public)
        .map_err(|_| "Claim signature is invalid")?;
    Ok(VerifiedClaim {
        valid: true,
        version: VERSION,
        testnet_address: receipt.testnet_address,
        mainnet_address: receipt.mainnet_address,
        mainnet_address_kind,
        snapshot_sha256: receipt.snapshot_sha256,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        TensorCashNetwork::{Mainnet, Testnet0},
        derive, generate,
    };
    use serde_json::{Value, json};

    const SNAPSHOT: &str = "abababababababababababababababababababababababababababababababab";

    #[test]
    fn canonical_message_vector() {
        let zero = "0".repeat(64);
        let expected = concat!(
            "Nulrix-Testnet0-Claim-v1\n",
            "testnet_address:tmExample\n",
            "mainnet_address:t1Example\n",
            "snapshot_sha256:",
            "0000000000000000000000000000000000000000000000000000000000000000"
        );
        assert_eq!(
            canonical_message("tmExample", "t1Example", &zero).as_bytes(),
            expected.as_bytes()
        );
        assert_eq!(
            hex::encode(claim_digest("tmExample", "t1Example", &zero)),
            "cab80ffe5ab27c1249d2906769dd5b12943ea13f00a3a75e4a12564401b4ba83"
        );
    }

    #[test]
    fn round_trip_for_all_mainnet_kinds() {
        let phrase = generate(&[13; 32]).unwrap();
        let payout = derive(&generate(&[27; 32]).unwrap(), Mainnet, 0).unwrap();
        let sender = derive(&phrase, Testnet0, 4).unwrap();
        for (dest, kind) in [
            (&payout.address, "p2pkh"),
            (&payout.tex_address, "tex"),
            (&payout.shielded_address, "shielded"),
        ] {
            let receipt = sign_testnet_claim(&phrase, 4, dest, SNAPSHOT).unwrap();
            assert_eq!(receipt.testnet_address, sender.address);
            assert_eq!(
                receipt,
                sign_testnet_claim(&phrase, 4, dest, SNAPSHOT).unwrap()
            );
            let verified = verify_testnet_claim(&serde_json::to_string(&receipt).unwrap()).unwrap();
            assert_eq!(
                verified,
                VerifiedClaim {
                    valid: true,
                    version: 1,
                    testnet_address: sender.address.clone(),
                    mainnet_address: dest.clone(),
                    mainnet_address_kind: kind,
                    snapshot_sha256: SNAPSHOT.into()
                }
            );
        }
    }

    #[test]
    fn rejects_address_and_snapshot_encoding_errors_and_mixed_unified_addresses() {
        let phrase = generate(&[13; 32]).unwrap();
        let payout = derive(&generate(&[27; 32]).unwrap(), Mainnet, 0).unwrap();
        let test = derive(&phrase, Testnet0, 0).unwrap();
        let (_, _, ua) = unified::Address::decode(&payout.shielded_address).unwrap();
        let mixed = unified::Address::try_from_items(
            unified::Revision::R0,
            vec![
                unified::Uitem::Data(ua.items()[0].clone()),
                unified::Uitem::Data(unified::Receiver::P2pkh([42; 20])),
            ],
        )
        .unwrap()
        .encode(&NetworkType::Main);
        assert!(ironwood::shielded_recipient(&mixed, Mainnet).is_ok());
        for invalid in [
            test.address,
            test.tex_address,
            test.shielded_address,
            mixed,
            payout.tex_address.to_uppercase(),
            payout.shielded_address.to_uppercase(),
            format!("{}\n", payout.address),
            "t1BadChecksum".into(),
        ] {
            assert!(
                sign_testnet_claim(&phrase, 0, &invalid, SNAPSHOT).is_err(),
                "{invalid}"
            );
        }
        for invalid in [
            "0".repeat(63),
            "0".repeat(65),
            "z".repeat(64),
            SNAPSHOT.to_uppercase(),
        ] {
            assert!(sign_testnet_claim(&phrase, 0, &payout.address, &invalid).is_err());
        }
        assert!(sign_testnet_claim(&phrase, 1 << 31, &payout.address, SNAPSHOT).is_err());
    }

    #[test]
    fn rejects_tampering_foreign_key_and_noncanonical_fields() {
        let phrase = generate(&[13; 32]).unwrap();
        let payout = derive(&generate(&[27; 32]).unwrap(), Mainnet, 0).unwrap();
        let sender = derive(&phrase, Testnet0, 0).unwrap();
        let receipt = sign_testnet_claim(&phrase, 0, &payout.address, SNAPSHOT).unwrap();
        let foreign = sign_testnet_claim(&phrase, 1, &payout.address, SNAPSHOT).unwrap();
        let original = serde_json::to_value(&receipt).unwrap();
        for (field, value) in [
            ("version", json!(2)),
            ("mainnet_address", json!(payout.tex_address)),
            ("snapshot_sha256", json!("0".repeat(64))),
            ("testnet_address", json!(foreign.testnet_address)),
            ("testnet_address", json!(sender.tex_address)),
            ("testnet_address", json!(sender.shielded_address)),
            ("pubkey_hex", json!(foreign.pubkey_hex)),
            ("pubkey_hex", json!(receipt.pubkey_hex.to_uppercase())),
            ("signature_hex", json!("00".repeat(64))),
            ("signature_hex", json!(receipt.signature_hex.to_uppercase())),
            ("snapshot_sha256", json!(SNAPSHOT.to_uppercase())),
            ("mainnet_address", json!(sender.address)),
            (
                "mainnet_address",
                json!(payout.shielded_address.to_uppercase()),
            ),
            ("unknown", Value::Null),
        ] {
            let mut modified = original.clone();
            modified[field] = value;
            assert!(
                verify_testnet_claim(&modified.to_string()).is_err(),
                "field: {field}"
            );
        }
        let s = serde_json::to_string(&receipt).unwrap();
        assert!(
            verify_testnet_claim(&format!("{}{}", s, " ".repeat(MAX_RECEIPT_BYTES - s.len())))
                .is_ok()
        );
        assert_eq!(
            verify_testnet_claim(&format!(
                "{}{}",
                s,
                " ".repeat(MAX_RECEIPT_BYTES + 1 - s.len())
            )),
            Err("Claim JSON exceeds 4 KiB")
        );
        assert!(verify_testnet_claim(&s.replacen("{", "{\"version\":1,", 1)).is_err());
    }

    #[test]
    fn signature_fixture_is_stable_and_high_s_is_rejected() {
        // Public test seeds only; the noncanonical fixture is used only in a rejection test.
        let phrase = generate(&[13; 32]).unwrap();
        let payout = derive(&generate(&[27; 32]).unwrap(), Mainnet, 0).unwrap();
        let mut receipt = sign_testnet_claim(&phrase, 0, &payout.address, SNAPSHOT).unwrap();
        assert_eq!(
            receipt.testnet_address,
            "tmUxTRcmiNKaW1FXt7wpwf6cAhdNP8TUjRj"
        );
        assert_eq!(
            receipt.signature_hex,
            concat!(
                "567f4f8e8c9b30a5582abb2c5e3575821e0a03e7acd101cd511cca9402856c1d",
                "6188191732db3edf512093a0babcd38a4faffcabef294912fba7e797a3581799",
            )
        );
        let canonical = receipt.signature_hex.clone();
        receipt.signature_hex = concat!(
            "567f4f8e8c9b30a5582abb2c5e3575821e0a03e7acd101cd511cca9402856c1d",
            "9e77e6e8cd24c120aedf6c5f45432c746afee03ac01f5728c42a76f52cde29a8",
        )
        .into();
        assert_eq!(
            verify_testnet_claim(&serde_json::to_string(&receipt).unwrap()),
            Err("Claim signature is invalid")
        );
        // Assert the regression exercises the low-S rule, not an unrelated malformed signature.
        let mut parsed =
            Signature::from_compact(&hex::decode(&receipt.signature_hex).unwrap()).unwrap();
        parsed.normalize_s();
        assert_eq!(hex::encode(parsed.serialize_compact()), canonical);
    }
}
