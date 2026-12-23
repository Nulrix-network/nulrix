#![forbid(unsafe_code)]
use bip32::{DerivationPath, XPrv};
use bip39::{Language, Mnemonic};
use rand_chacha::ChaCha20Rng;
use rand_core::SeedableRng;
use secp256k1::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, convert::Infallible, str::FromStr};
use zcash_address::{ConversionError, ToAddress, TryFromAddress, ZcashAddress};
use zcash_primitives::transaction::{
    TxVersion,
    builder::{BuildConfig, Builder, BundlePadding},
    fees::fixed,
};
use zcash_protocol::{
    TxId,
    consensus::{BlockHeight, BranchId, NetworkType, NetworkUpgrade, Parameters},
    value::Zatoshis,
};
use zcash_transparent::{
    address::TransparentAddress,
    builder::{NoPqKeys, TransparentSigningSet},
    bundle::{OutPoint, TxOut},
};
use zeroize::Zeroizing;

mod claim;
pub use claim::{ClaimReceipt, VerifiedClaim, sign_testnet_claim, verify_testnet_claim};
pub mod ironwood;

type Result<T> = std::result::Result<T, &'static str>;
const MAX_SELECTED: usize = 512; // Below the gateway's 100 KiB decoded broadcast limit.
const MAX_UTXOS: usize = 8192;
const MARGINAL: u64 = 1_000; // TensorCash fee policy, including on low-height Testnet-0.
const GRACE_ACTIONS: usize = 2;
const MAX_EXPIRY: u32 = 499_999_999;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TensorCashNetwork {
    Testnet0,
    Mainnet,
    Regtest,
}
impl FromStr for TensorCashNetwork {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "testnet0" => Ok(Self::Testnet0),
            "mainnet" => Ok(Self::Mainnet),
            "regtest" => Ok(Self::Regtest),
            _ => Err("Unknown network"),
        }
    }
}
impl Parameters for TensorCashNetwork {
    fn network_type(&self) -> NetworkType {
        match self {
            Self::Mainnet => NetworkType::Main,
            Self::Testnet0 => NetworkType::Test,
            Self::Regtest => NetworkType::Regtest,
        }
    }
    fn activation_height(&self, nu: NetworkUpgrade) -> Option<BlockHeight> {
        use NetworkUpgrade::*;
        Some(BlockHeight::from_u32(if *self != Self::Mainnet {
            1
        } else {
            match nu {
                Overwinter => 347_500,
                Sapling => 419_200,
                Blossom => 653_600,
                Heartwood => 903_000,
                Canopy => 1_046_400,
                Nu5 => 1_687_104,
                Nu6 => 2_726_400,
                Nu6_1 => 3_146_400,
                Nu6_2 => 3_364_600,
                Nu6_3 => 3_428_143,
                Nu7 => 3_543_405,
                Nu8 => 3_685_000,
            }
        }))
    }
}
impl TensorCashNetwork {
    // Regtest and Testnet-0 share the P2PKH and TEX address encodings.
    fn address_network(self) -> NetworkType {
        if self == Self::Mainnet {
            NetworkType::Main
        } else {
            NetworkType::Test
        }
    }
    fn checked_target(self, tip: u32) -> Result<BlockHeight> {
        let target = tip
            .checked_add(1)
            .filter(|h| *h <= MAX_EXPIRY)
            .ok_or("Invalid tip height")?
            .into();
        if BranchId::for_height(&self, target) != BranchId::Nu8 {
            return Err("V7 is not active at this height");
        }
        Ok(target)
    }
}
fn parse_mnemonic(phrase: &str) -> Result<Mnemonic> {
    if phrase.len() > 512 {
        return Err("Expected a valid 24-word English mnemonic");
    }
    let m = Mnemonic::parse_in(Language::English, phrase)
        .map_err(|_| "Invalid mnemonic checksum or words")?;
    if m.word_count() != 24 {
        return Err("Expected a 24-word mnemonic");
    }
    Ok(m)
}
pub fn generate(entropy: &[u8]) -> Result<String> {
    if entropy.len() != 32 {
        return Err("Expected 32 bytes of entropy");
    }
    Mnemonic::from_entropy_in(Language::English, entropy)
        .map(|m| m.to_string())
        .map_err(|_| "Invalid entropy")
}
fn key(phrase: &str, network: TensorCashNetwork, index: u32) -> Result<SecretKey> {
    let coin = if network == TensorCashNetwork::Mainnet {
        133
    } else {
        1
    };
    if index >= (1 << 31) {
        return Err("Invalid address index");
    }
    let path: DerivationPath = format!("m/44'/{coin}'/0'/0/{index}")
        .parse()
        .map_err(|_| "Invalid derivation path")?;
    let seed = Zeroizing::new(parse_mnemonic(phrase)?.to_seed_normalized(""));
    let xprv = XPrv::derive_from_path(&*seed, &path).map_err(|_| "Key derivation failed")?;
    let bytes = Zeroizing::new(xprv.to_bytes());
    SecretKey::from_secret_bytes(*bytes).map_err(|_| "Invalid derived key")
}
#[derive(Debug, Serialize)]
pub struct Account {
    pub address: String,
    pub tex_address: String,
    pub shielded_address: String,
    pub fvk_hex: String,
}
pub fn derive(phrase: &str, network: TensorCashNetwork, index: u32) -> Result<Account> {
    let mut secret = key(phrase, network, index)?;
    let public = PublicKey::from_secret_key(&secret);
    secret.non_secure_erase();
    let TransparentAddress::PublicKeyHash(pkh) = TransparentAddress::from_pubkey(&public) else {
        return Err("Unexpected public key format");
    };
    let net = network.address_network();
    let (shielded_address, fvk_hex) = ironwood::account(phrase, network, index)?;
    Ok(Account {
        shielded_address,
        fvk_hex,
        address: ZcashAddress::from_transparent_p2pkh(net, pkh).to_string(),
        tex_address: ZcashAddress::from_tex(net, pkh).to_string(),
    })
}
struct Receiver([u8; 20]);
impl TryFromAddress for Receiver {
    type Error = Infallible;
    fn try_from_transparent_p2pkh(
        _: NetworkType,
        hash: [u8; 20],
    ) -> std::result::Result<Self, ConversionError<Self::Error>> {
        Ok(Self(hash))
    }
    fn try_from_tex(
        _: NetworkType,
        hash: [u8; 20],
    ) -> std::result::Result<Self, ConversionError<Self::Error>> {
        Ok(Self(hash))
    }
}
pub fn recipient(to: &str, network: TensorCashNetwork) -> Result<TransparentAddress> {
    if to.len() > 100 || to.trim() != to {
        return Err("Invalid address");
    }
    let a: ZcashAddress = to.parse().map_err(|_| "Invalid address")?;
    // Require canonical encoding, including lower-case Bech32m.
    if a.to_string() != to {
        return Err("Non-canonical address encoding");
    }
    a.convert_if_network::<Receiver>(network.address_network())
        .map(|r| TransparentAddress::PublicKeyHash(r.0))
        .map_err(|_| "Only same-network P2PKH or TEX is supported")
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Utxo {
    pub txid: String,
    pub vout: u32,
    pub satoshis: u64,
    pub height: u32,
    pub confirmations: u32,
    pub script_hex: String,
    pub is_coinbase: bool,
    pub spendable: bool,
}
#[derive(Debug, Serialize)]
pub struct Quote {
    pub fee_zat: u64,
    pub change_zat: u64,
    pub immature_zat: u64,
    pub max_zat: u64,
}
struct Selection<'a> {
    quote: Quote,
    coins: Vec<(&'a Utxo, TxId)>,
}
fn fee(input_count: usize) -> u64 {
    MARGINAL * input_count.max(GRACE_ACTIONS) as u64
}
fn zat(n: u64) -> Result<Zatoshis> {
    Zatoshis::from_u64(n).map_err(|_| "Amount outside valid monetary range")
}
fn sum(a: u64, b: u64) -> Result<u64> {
    let n = a.checked_add(b).ok_or("Amount overflow")?;
    zat(n)?;
    Ok(n)
}
type EligibleCoins<'a> = Vec<(&'a Utxo, TxId)>;
fn eligible_coins(utxos: &[Utxo], tip: u32) -> Result<(EligibleCoins<'_>, u64)> {
    if utxos.len() > MAX_UTXOS {
        return Err("Too many UTXOs");
    }
    let mut seen = HashSet::new();
    let mut immature = 0;
    let mut spendable = Vec::new();
    for u in utxos {
        if u.txid.len() != 64 || !u.txid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid UTXO txid");
        }
        let txid: TxId = TxId::from_hex(&u.txid).map_err(|_| "Invalid UTXO txid")?;
        if !seen.insert((txid, u.vout)) {
            return Err("Duplicate outpoint");
        }
        zat(u.satoshis)?;
        if u.height > tip || u.confirmations != tip.saturating_sub(u.height).saturating_add(1) {
            return Err("UTXO confirmations do not match the current tip; refresh");
        }
        if u.is_coinbase && u.confirmations < 100 {
            immature = sum(immature, u.satoshis)?;
        } else if u.spendable && u.satoshis > 0 {
            spendable.push((u, txid));
        }
    }
    spendable.sort_unstable_by(|(a, ta), (b, tb)| {
        b.satoshis
            .cmp(&a.satoshis)
            .then_with(|| ta.as_ref().cmp(tb.as_ref()))
            .then_with(|| a.vout.cmp(&b.vout))
    });
    Ok((spendable, immature))
}
fn select(utxos: &[Utxo], amount: u64, tip: u32) -> Result<Selection<'_>> {
    zat(amount)?;
    let (mut spendable, immature) = eligible_coins(utxos, tip)?;
    let mut total = 0;
    let mut max_zat = 0;
    let mut pick = None;
    spendable.truncate(MAX_SELECTED);
    for (i, (u, _)) in spendable.iter().enumerate() {
        total = sum(total, u.satoshis)?;
        let f = fee(i + 1);
        if let Some(net) = total.checked_sub(f) {
            max_zat = max_zat.max(net);
            if pick.is_none() && amount > 0 && net >= amount {
                let change = net - amount;
                pick = Some((
                    i + 1,
                    if change < MARGINAL { f + change } else { f },
                    if change < MARGINAL { 0 } else { change },
                ));
            }
        }
    }
    if amount == 0 {
        return Ok(Selection {
            quote: Quote {
                fee_zat: 0,
                change_zat: 0,
                immature_zat: immature,
                max_zat,
            },
            coins: vec![],
        });
    }
    let (n, fee_zat, change_zat) = pick.ok_or("Insufficient mature funds for amount and fee")?;
    spendable.truncate(n);
    Ok(Selection {
        quote: Quote {
            fee_zat,
            change_zat,
            immature_zat: immature,
            max_zat,
        },
        coins: spendable,
    })
}
pub fn estimate(
    utxos: &[Utxo],
    to: &str,
    amount: u64,
    tip: u32,
    network: TensorCashNetwork,
) -> Result<Quote> {
    network.checked_target(tip)?;
    recipient(to, network)?;
    Ok(select(utxos, amount, tip)?.quote)
}
#[derive(Debug, Serialize)]
pub struct SignedTx {
    pub txid_hex: String,
    pub raw_tx_hex: String,
    pub fee_zat: u64,
    pub change_zat: u64,
}
#[allow(clippy::too_many_arguments)]
pub fn sign(
    phrase: &str,
    network: TensorCashNetwork,
    index: u32,
    utxos: &[Utxo],
    to: &str,
    amount: u64,
    tip: u32,
    rng_seed: &[u8],
) -> Result<SignedTx> {
    if amount == 0 {
        return Err("Amount must be positive");
    }
    let target = network.checked_target(tip)?;
    let expiry = tip
        .checked_add(40)
        .filter(|h| *h <= MAX_EXPIRY)
        .ok_or("Invalid expiry height")?;
    let to = recipient(to, network)?;
    let chosen = select(utxos, amount, tip)?;
    let rng_seed = Zeroizing::new(
        <[u8; 32]>::try_from(rng_seed).map_err(|_| "Expected 32 bytes of RNG seed")?,
    );
    let mut set = TransparentSigningSet::new();
    let mut sk = key(phrase, network, index)?;
    let pubkey = set.add_key(sk);
    sk.non_secure_erase();
    let mine = TransparentAddress::from_pubkey(&pubkey);
    let TransparentAddress::PublicKeyHash(my_hash) = mine else {
        return Err("Unexpected public key format");
    };
    let expected_script = format!("76a914{}88ac", hex::encode(my_hash));
    let mut builder = Builder::new(
        network,
        target,
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor: None,
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    )
    .with_expiry_height(expiry.into());
    builder
        .propose_version::<Infallible>(TxVersion::V7)
        .map_err(|_| "V7 unavailable")?;
    for (u, id) in chosen.coins {
        if !u.script_hex.eq_ignore_ascii_case(&expected_script) {
            return Err("UTXO does not belong to this wallet address");
        }
        let coin = TxOut::new(zat(u.satoshis)?, mine.script().into());
        builder
            .add_transparent_p2pkh_input(pubkey, OutPoint::new(*id.as_ref(), u.vout), coin)
            .map_err(|_| "Unsupported UTXO script")?;
    }
    builder
        .add_transparent_output(&to, zat(amount)?)
        .map_err(|_| "Invalid destination output")?;
    if chosen.quote.change_zat > 0 {
        builder
            .add_transparent_output(&mine, zat(chosen.quote.change_zat)?)
            .map_err(|_| "Invalid change output")?;
    }
    let built = builder
        .build(
            &set,
            &NoPqKeys,
            &[],
            &[],
            ChaCha20Rng::from_seed(*rng_seed),
            &TransparentOnly,
            &TransparentOnly,
            &fixed::FeeRule::non_standard(zat(chosen.quote.fee_zat)?),
        )
        .map_err(|_| "Canonical V7 builder rejected the transaction")?;
    let tx = built.transaction();
    let mut raw = Vec::new();
    tx.write(&mut raw).map_err(|_| "V7 serialization failed")?;
    if raw.len() > 100 * 1024 {
        return Err("Transaction exceeds the gateway size limit");
    }
    Ok(SignedTx {
        txid_hex: tx.txid().to_string(),
        raw_tx_hex: hex::encode(raw),
        fee_zat: chosen.quote.fee_zat,
        change_zat: chosen.quote.change_zat,
    })
}

// No shielded anchors, inputs, or outputs are ever configured. Fail closed if the
// upstream builder unexpectedly tries to enter a Sapling proving path.
struct TransparentOnly;
impl sapling::prover::SpendProver for TransparentOnly {
    type Proof = Infallible;
    fn prepare_circuit(
        _: sapling::ProofGenerationKey,
        _: sapling::Diversifier,
        _: sapling::Rseed,
        _: sapling::value::NoteValue,
        _: jubjub::Fr,
        _: sapling::value::ValueCommitTrapdoor,
        _: bls12_381::Scalar,
        _: sapling::MerklePath,
    ) -> Option<sapling::circuit::Spend> {
        None
    }
    fn create_proof<R: rand_core::Rng>(
        &self,
        _: sapling::circuit::Spend,
        _: &mut R,
    ) -> Self::Proof {
        panic!("Shielded spending is not supported")
    }
    fn encode_proof(proof: Self::Proof) -> sapling::bundle::GrothProofBytes {
        match proof {}
    }
}
impl sapling::prover::OutputProver for TransparentOnly {
    type Proof = Infallible;
    fn prepare_circuit(
        _: &sapling::keys::EphemeralSecretKey,
        _: sapling::PaymentAddress,
        _: jubjub::Fr,
        _: sapling::value::NoteValue,
        _: sapling::value::ValueCommitTrapdoor,
    ) -> sapling::circuit::Output {
        panic!("Shielded outputs are not supported")
    }
    fn create_proof<R: rand_core::Rng>(
        &self,
        _: sapling::circuit::Output,
        _: &mut R,
    ) -> Self::Proof {
        panic!("Shielded outputs are not supported")
    }
    fn encode_proof(proof: Self::Proof) -> sapling::bundle::GrothProofBytes {
        match proof {}
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::*;
    use wasm_bindgen::prelude::*;
    fn report(e: &str) -> JsValue {
        js_sys_error(e)
    }
    fn js_sys_error(e: &str) -> JsValue {
        JsValue::from_str(e)
    }
    fn load(input: &str) -> std::result::Result<Vec<Utxo>, JsValue> {
        if input.len() > 4 * 1024 * 1024 {
            return Err(report("UTXO JSON is too large"));
        }
        serde_json::from_str(input).map_err(|_| report("Invalid UTXO JSON"))
    }
    fn json<T: Serialize>(value: T) -> std::result::Result<String, JsValue> {
        serde_json::to_string(&value).map_err(|_| report("Could not serialize wallet result"))
    }
    #[wasm_bindgen]
    pub fn generate_mnemonic(entropy32: &[u8]) -> std::result::Result<String, JsValue> {
        generate(entropy32).map_err(report)
    }
    #[wasm_bindgen]
    pub fn validate_mnemonic(phrase: &str) -> bool {
        parse_mnemonic(phrase).is_ok()
    }
    #[wasm_bindgen]
    pub fn derive_account(
        phrase: &str,
        network: &str,
        index: u32,
    ) -> std::result::Result<String, JsValue> {
        json(derive(phrase, network.parse().map_err(report)?, index).map_err(report)?)
    }
    #[wasm_bindgen]
    pub fn sign_testnet_claim(
        phrase: &str,
        index: u32,
        mainnet_address: &str,
        snapshot_sha256: &str,
    ) -> std::result::Result<String, JsValue> {
        json(
            super::sign_testnet_claim(phrase, index, mainnet_address, snapshot_sha256)
                .map_err(report)?,
        )
    }
    #[wasm_bindgen]
    pub fn verify_testnet_claim(receipt_json: &str) -> std::result::Result<String, JsValue> {
        json(super::verify_testnet_claim(receipt_json).map_err(report)?)
    }
    #[wasm_bindgen]
    pub fn validate_address(addr: &str, network: &str) -> bool {
        address_kind(addr, network).is_ok()
    }
    #[wasm_bindgen]
    pub fn address_kind(addr: &str, network: &str) -> std::result::Result<String, JsValue> {
        let net = network.parse().map_err(report)?;
        if let Ok(TransparentAddress::PublicKeyHash(hash)) = recipient(addr, net) {
            return Ok(
                if ZcashAddress::from_tex(net.address_network(), hash).to_string() == addr {
                    "tex"
                } else {
                    "p2pkh"
                }
                .into(),
            );
        }
        ironwood::shielded_recipient(addr, net).map_err(report)?;
        Ok("shielded".into())
    }
    #[wasm_bindgen]
    pub fn scan_ironwood_batch(
        state_json: &str,
        fvk_hex: &str,
        blocks_json: &str,
    ) -> std::result::Result<String, JsValue> {
        json(ironwood::scan(state_json, fvk_hex, blocks_json).map_err(report)?)
    }
    #[wasm_bindgen]
    pub fn estimate_shielded_fee(request_json: &str) -> std::result::Result<String, JsValue> {
        let request = ironwood::Request::deserialize(request_json).map_err(report)?;
        json(ironwood::estimate(&request).map_err(report)?)
    }
    #[wasm_bindgen]
    pub fn build_ironwood_transaction(
        phrase: &str,
        request_json: &str,
        rng_seed: &[u8],
    ) -> std::result::Result<String, JsValue> {
        let request = ironwood::Request::deserialize(request_json).map_err(report)?;
        json(ironwood::sign(phrase, &request, rng_seed).map_err(report)?)
    }
    #[wasm_bindgen]
    pub fn warmup_prover() {
        ironwood::warmup();
    }
    #[wasm_bindgen]
    pub fn estimate_fee(
        utxos_json: &str,
        to_addr: &str,
        amount_zat: u64,
        tip_height: u32,
        network: &str,
    ) -> std::result::Result<String, JsValue> {
        json(
            estimate(
                &load(utxos_json)?,
                to_addr,
                amount_zat,
                tip_height,
                network.parse().map_err(report)?,
            )
            .map_err(report)?,
        )
    }
    #[wasm_bindgen]
    #[allow(clippy::too_many_arguments)]
    pub fn build_signed_v7_tx(
        phrase: &str,
        network: &str,
        index: u32,
        utxos_json: &str,
        to_addr: &str,
        amount_zat: u64,
        tip_height: u32,
        rng_seed32: &[u8],
    ) -> std::result::Result<String, JsValue> {
        json(
            sign(
                phrase,
                network.parse().map_err(report)?,
                index,
                &load(utxos_json)?,
                to_addr,
                amount_zat,
                tip_height,
                rng_seed32,
            )
            .map_err(report)?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zcash_primitives::transaction::Transaction;
    const NET: TensorCashNetwork = TensorCashNetwork::Regtest;
    const TIP: u32 = 102;
    fn phrase() -> String {
        generate(&[0u8; 32]).unwrap()
    }
    fn dest() -> Account {
        derive(&generate(&[1u8; 32]).unwrap(), NET, 0).unwrap()
    }
    fn coin(id: u8, satoshis: u64, confirmations: u32, coinbase: bool) -> Utxo {
        let a = derive(&phrase(), NET, 0).unwrap();
        let TransparentAddress::PublicKeyHash(h) = recipient(&a.address, NET).unwrap() else {
            unreachable!()
        };
        Utxo {
            txid: hex::encode([id; 32]),
            vout: 0,
            satoshis,
            confirmations,
            height: TIP - confirmations + 1,
            script_hex: format!("76a914{}88ac", hex::encode(h)),
            is_coinbase: coinbase,
            spendable: true,
        }
    }
    #[test]
    fn bip39_vectors_and_checksum() {
        assert_eq!(phrase(), format!("{}art", "abandon ".repeat(23)));
        assert_eq!(parse_mnemonic(&phrase()).unwrap().word_count(), 24);
        assert!(parse_mnemonic(&"abandon ".repeat(24)).is_err());
        assert!(generate(&[0u8; 16]).is_err());
    }
    #[test]
    fn derivation_networks_and_index() {
        let p = phrase();
        let t = derive(&p, NET, 0).unwrap();
        let test0 = derive(&p, TensorCashNetwork::Testnet0, 0).unwrap();
        let main = derive(&p, TensorCashNetwork::Mainnet, 0).unwrap();
        assert_eq!(t.address, test0.address);
        assert_ne!(t.address, derive(&p, NET, 1).unwrap().address);
        assert!(derive(&p, NET, 1 << 31).is_err());
        assert!(t.address.starts_with("tm") && t.tex_address.starts_with("textest1"));
        assert!(main.address.starts_with("t1") && main.tex_address.starts_with("tex1"));
        assert_eq!(
            recipient(&t.address, NET).unwrap(),
            recipient(&t.tex_address, NET).unwrap()
        );
        assert!(recipient(&t.tex_address.to_uppercase(), NET).is_err());
        assert!(
            recipient(&main.address, NET).is_err() && recipient(&main.tex_address, NET).is_err()
        );
        assert_eq!(
            u32::from(BranchId::for_height(&NET, 1u32.into())),
            0x42e13092
        );
    }
    #[test]
    fn maturity_dust_and_logical_actions() {
        let to = dest().address;
        let q = estimate(
            &[coin(1, 200_000, 99, true), coin(2, 12_500, 100, true)],
            &to,
            10_000,
            TIP,
            NET,
        )
        .unwrap();
        assert_eq!(
            (q.fee_zat, q.change_zat, q.immature_zat, q.max_zat),
            (2_500, 0, 200_000, 10_500)
        );
        let coins = [
            coin(1, 11_000, 1, false),
            coin(2, 11_000, 1, false),
            coin(3, 11_000, 1, false),
        ];
        let q = estimate(&coins, &to, 25_000, TIP, NET).unwrap();
        assert_eq!((q.fee_zat, q.change_zat, q.max_zat), (3_000, 5_000, 30_000));
        assert!(estimate(&coins[..2], &to, 25_000, TIP, NET).is_err());
        let mut broken = coins[0].clone();
        broken.confirmations = 100;
        assert!(estimate(&[broken], &to, 1, TIP, NET).is_err());
        assert!(estimate(&[coins[0].clone(), coins[0].clone()], &to, 1, TIP, NET).is_err());
    }
    #[test]
    fn canonical_v7_for_p2pkh_and_tex() {
        let d = dest();
        let u = coin(1, 100_000, 100, true);
        let sign_to = |to| {
            sign(
                &phrase(),
                NET,
                0,
                std::slice::from_ref(&u),
                to,
                30_000,
                TIP,
                &[3u8; 32],
            )
            .unwrap()
        };
        let p = sign_to(&d.address);
        let t = sign_to(&d.tex_address);
        assert_eq!(p.raw_tx_hex, t.raw_tx_hex);
        let raw = hex::decode(p.raw_tx_hex).unwrap();
        let tx = Transaction::read(raw.as_slice(), BranchId::Nu8).unwrap();
        assert_eq!(tx.version(), TxVersion::V7);
        assert_eq!(u32::from(tx.expiry_height()), TIP + 40);
        assert_eq!(tx.txid().to_string(), p.txid_hex);
        assert_eq!((p.fee_zat, p.change_zat), (2000, 68000));
        let mut bad = u;
        bad.script_hex = "51".into();
        assert!(
            sign(
                &phrase(),
                NET,
                0,
                &[bad],
                &d.address,
                30_000,
                TIP,
                &[0u8; 32]
            )
            .is_err()
        );
    }
}
