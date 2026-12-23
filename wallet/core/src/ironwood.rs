//! Wallet integration with the upstream Ironwood V3 note domain and V7 builder.
use super::*;
use incrementalmerkletree::{frontier::CommitmentTree, witness::IncrementalWitness};
use orchard::{
    Anchor, Note,
    keys::{
        Diversifier, FullViewingKey, PreparedIncomingViewingKey, Scope, SpendAuthorizingKey,
        SpendingKey,
    },
    note::{ExtractedNoteCommitment, NoteVersion, Nullifier, RandomSeed, Rho},
    note_encryption::{
        CompactAction, CompactNoteCiphertextBytes, ENC_CIPHERTEXT_SIZE, IronwoodDomain,
        NoteCiphertextBytes,
    },
    tree::{MerkleHashOrchard, MerklePath},
    value::NoteValue,
};
use std::collections::HashMap;
use zcash_address::unified::{self, Container, Encoding};
use zcash_note_encryption::{EphemeralKeyBytes, ShieldedOutput, try_note_decryption};
use zcash_primitives::{
    merkle_tree::{
        read_commitment_tree, read_incremental_witness, write_commitment_tree,
        write_incremental_witness,
    },
    transaction::{Transaction, builder::cached_orchard_proving_key},
};
use zcash_protocol::memo::MemoBytes;

type Tree = CommitmentTree<MerkleHashOrchard, 32>;
type Witness = IncrementalWitness<MerkleHashOrchard, 32>;
const MAX_STATE: usize = 32 * 1024 * 1024;
const MAX_BATCH: usize = 32 * 1024 * 1024;
// Bound proof work and stay comfortably under the 100 KiB decoded gateway limit.
const MAX_ACTIONS: usize = 32;

fn decode<const N: usize>(input: &str) -> Result<[u8; N]> {
    let mut out = [0; N];
    hex::decode_to_slice(input, &mut out).map_err(|_| "Invalid Ironwood hex field")?;
    Ok(out)
}
fn spending_key(phrase: &str, network: TensorCashNetwork, index: u32) -> Result<SpendingKey> {
    let coin = if network == TensorCashNetwork::Mainnet {
        133
    } else {
        1
    };
    let account = zip32::AccountId::try_from(index).map_err(|_| "Invalid ZIP-32 account index")?;
    let seed = Zeroizing::new(parse_mnemonic(phrase)?.to_seed_normalized(""));
    SpendingKey::from_zip32_seed(&seed[..], coin, account).map_err(|_| "ZIP-32 derivation failed")
}
pub(crate) fn account(
    phrase: &str,
    network: TensorCashNetwork,
    index: u32,
) -> Result<(String, String)> {
    let fvk = FullViewingKey::from(&spending_key(phrase, network, index)?);
    let receiver = fvk.address_at(0u32, Scope::External);
    // zcash_address 0.15.0 has no Ironwood typecode. TensorCash routes its
    // Orchard-format receiver only to V7 Ironwood; never add a transparent fallback.
    let ua = unified::Address::try_from_items(
        unified::Revision::R0,
        vec![unified::Uitem::Data(unified::Receiver::Orchard(
            receiver.to_raw_address_bytes(),
        ))],
    )
    .map_err(|_| "Unified Address encoding failed")?;
    Ok((
        ua.encode(&network.address_network()),
        hex::encode(fvk.to_bytes()),
    ))
}

pub(crate) fn shielded_recipient(to: &str, network: TensorCashNetwork) -> Result<orchard::Address> {
    if to.len() > 4096 || to.trim() != to {
        return Err("Invalid Unified Address");
    }
    let (net, revision, ua) =
        unified::Address::decode(to).map_err(|_| "Invalid Unified Address")?;
    if revision != unified::Revision::R0
        || net != network.address_network()
        || ua.encode(&net) != to
    {
        return Err("Wrong-network or non-canonical Unified Address");
    }
    ua.items()
        .iter()
        .find_map(|item| match item {
            unified::Receiver::Orchard(bytes) => {
                Option::from(orchard::Address::from_raw_address_bytes(bytes))
            }
            _ => None,
        })
        .ok_or("Unified Address has no valid Ironwood receiver")
}

#[derive(Deserialize)]
struct Batch {
    tip_height: u32,
    from: u32,
    to: u32,
    start_prev_hash: String,
    end_hash: String,
    blocks: Vec<Block>,
}
#[derive(Deserialize)]
struct Block {
    height: u32,
    hash: String,
    prev_hash: String,
    #[serde(default)]
    txs: Vec<CompactTx>,
}
#[derive(Deserialize)]
struct CompactTx {
    txid: String,
    actions: Vec<Output>,
}
#[derive(Deserialize)]
struct Output {
    nullifier: String,
    cmx: String,
    ephemeral_key: String,
    enc_ciphertext: String,
}
struct EncryptedOutput {
    cmx: ExtractedNoteCommitment,
    epk: EphemeralKeyBytes,
    ciphertext: NoteCiphertextBytes,
}
impl ShieldedOutput<IronwoodDomain> for EncryptedOutput {
    fn ephemeral_key(&self) -> EphemeralKeyBytes {
        self.epk.clone()
    }
    fn cmstar(&self) -> &ExtractedNoteCommitment {
        &self.cmx
    }
    fn enc_ciphertext(&self) -> Option<&NoteCiphertextBytes> {
        Some(&self.ciphertext)
    }
    fn enc_ciphertext_compact(&self) -> CompactNoteCiphertextBytes {
        self.ciphertext.0[..52]
            .try_into()
            .map(orchard::note_encryption::NoteBytesData)
            .expect("fixed ciphertext length")
    }
}
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
enum NoteScope {
    External,
    Internal,
}
impl From<NoteScope> for Scope {
    fn from(value: NoteScope) -> Self {
        match value {
            NoteScope::External => Self::External,
            NoteScope::Internal => Self::Internal,
        }
    }
}
#[derive(Clone, Deserialize, Serialize)]
struct Record {
    txid: String,
    action_idx: u32,
    height: u32,
    position: u32,
    value_zat: u64,
    rseed_hex: String,
    rho_hex: String,
    diversifier_hex: String,
    scope: NoteScope,
    nullifier_hex: String,
    memo: Option<String>,
    spent_height: Option<u32>,
    spent_txid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    witness_hex: Option<String>,
}
impl Record {
    fn to_note(&self, fvk: &FullViewingKey) -> Result<Note> {
        let recipient = fvk.address(
            Diversifier::from_bytes(decode(&self.diversifier_hex)?),
            self.scope.into(),
        );
        let rho: Rho =
            Option::from(Rho::from_bytes(&decode(&self.rho_hex)?)).ok_or("Bad note rho")?;
        let rseed = Option::from(RandomSeed::from_bytes(decode(&self.rseed_hex)?, &rho))
            .ok_or("Bad note seed")?;
        let note: Note = Option::from(Note::from_parts(
            recipient,
            NoteValue::from_raw(zat(self.value_zat)?.into()),
            rho,
            rseed,
            NoteVersion::V3,
        ))
        .ok_or("Bad Ironwood note")?;
        if note.nullifier(fvk).to_bytes() != decode::<32>(&self.nullifier_hex)? {
            return Err("Scanned note does not belong to the signing account");
        }
        Ok(note)
    }
    fn to_witness(&self) -> Result<Witness> {
        let b = hex::decode(self.witness_hex.as_deref().ok_or("Missing note witness")?)
            .map_err(|_| "Bad witness encoding")?;
        let mut src = b.as_slice();
        let w = read_incremental_witness::<_, _, 32>(&mut src).map_err(|_| "Bad note witness")?;
        if !src.is_empty() || u64::from(w.witnessed_position()) != u64::from(self.position) {
            return Err("Bad note witness position");
        }
        Ok(w)
    }
}
#[derive(Default, Deserialize, Serialize)]
struct ShieldedState {
    synced_height: u32,
    synced_hash: String,
    tree_hex: String,
    fvk_hex: String,
    notes: Vec<Record>,
}
impl ShieldedState {
    fn load(input: &str) -> Result<Self> {
        if input.len() > MAX_STATE {
            return Err("Ironwood state too large");
        }
        if input.is_empty() {
            return Ok(Self::default());
        }
        let state: Self = serde_json::from_str(input).map_err(|_| "Invalid Ironwood state JSON")?;
        if state.synced_height == 0 || state.fvk_hex.len() != 192 {
            return Err("Invalid Ironwood checkpoint");
        }
        decode::<32>(&state.synced_hash)?;
        Ok(state)
    }
    fn tree(&self) -> Result<Tree> {
        if self.synced_height == 0 {
            return Ok(Tree::empty());
        }
        // 32 levels, 2 leaves, option flags, compact size and no trailing data.
        if self.tree_hex.len() > 2300 {
            return Err("Invalid Ironwood tree length");
        }
        let b = hex::decode(&self.tree_hex).map_err(|_| "Invalid Ironwood tree hex")?;
        let mut src = b.as_slice();
        let tree =
            read_commitment_tree::<_, _, 32>(&mut src).map_err(|_| "Invalid Ironwood tree")?;
        if !src.is_empty() {
            return Err("Trailing Ironwood tree data");
        }
        Ok(tree)
    }
}
#[derive(Serialize)]
pub struct ScanResult {
    reorg_detected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_json: Option<String>,
    synced_height: u32,
    synced_hash: String,
    shielded_balance_zat: u64,
    tree_root_hex: String,
    tree_size: usize,
    unspent_notes: Vec<Record>,
    history: Vec<Record>,
}
impl ScanResult {
    fn reorg(state: ShieldedState) -> Self {
        Self {
            reorg_detected: true,
            state_json: None,
            synced_height: state.synced_height,
            synced_hash: state.synced_hash,
            shielded_balance_zat: 0,
            tree_root_hex: String::new(),
            tree_size: 0,
            unspent_notes: vec![],
            history: vec![],
        }
    }
}

pub fn scan(state_json: &str, fvk_hex: &str, blocks_json: &str) -> Result<ScanResult> {
    if blocks_json.len() > MAX_BATCH {
        return Err("Ironwood batch too large");
    }
    let fvk =
        FullViewingKey::from_bytes(&decode(fvk_hex)?).ok_or("Invalid Ironwood full viewing key")?;
    let mut state = ShieldedState::load(state_json)?;
    if !state.fvk_hex.is_empty() && !fvk_hex.eq_ignore_ascii_case(&state.fvk_hex) {
        return Err("Ironwood state belongs to another account");
    }
    let batch: Batch =
        serde_json::from_str(blocks_json).map_err(|_| "Invalid Ironwood batch JSON")?;
    if batch.tip_height < state.synced_height {
        return Ok(ScanResult::reorg(state));
    }
    if batch.from
        != state
            .synced_height
            .checked_add(1)
            .ok_or("Height overflow")?
        || batch.blocks.len() > 200
    {
        return Err("Unexpected Ironwood batch range");
    }
    decode::<32>(&batch.start_prev_hash)?;
    decode::<32>(&batch.end_hash)?;
    if state.synced_height != 0 && batch.start_prev_hash != state.synced_hash {
        return Ok(ScanResult::reorg(state));
    }
    let mut prev = &batch.start_prev_hash;
    let mut height = batch.from - 1;
    for block in &batch.blocks {
        height = height.checked_add(1).ok_or("Height overflow")?;
        decode::<32>(&block.hash)?;
        if block.height != height {
            return Err("Non-contiguous Ironwood heights");
        }
        if &block.prev_hash != prev {
            return Ok(ScanResult::reorg(state));
        }
        prev = &block.hash;
    }
    if height != batch.to || height > batch.tip_height || prev != &batch.end_hash {
        return Err("Invalid Ironwood batch checkpoint");
    }
    let ivks = [NoteScope::External, NoteScope::Internal].map(|scope| {
        (
            scope,
            PreparedIncomingViewingKey::new(&fvk.to_ivk(scope.into())),
        )
    });
    let mut tree = state.tree()?;
    let mut watched: HashMap<[u8; 32], (usize, Witness)> = HashMap::new();
    for (i, note) in state
        .notes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.spent_height.is_none())
    {
        if watched
            .insert(decode(&note.nullifier_hex)?, (i, note.to_witness()?))
            .is_some()
        {
            return Err("Duplicate note nullifier");
        }
    }
    for block in batch.blocks {
        for tx in block.txs {
            decode::<32>(&tx.txid)?;
            for (action_idx, action) in tx.actions.into_iter().enumerate() {
                let nf_bytes = decode(&action.nullifier)?;
                let nf = Option::from(Nullifier::from_bytes(&nf_bytes))
                    .ok_or("Invalid Ironwood nullifier")?;
                let cmx = Option::from(ExtractedNoteCommitment::from_bytes(&decode(&action.cmx)?))
                    .ok_or("Invalid Ironwood cmx")?;
                let epk = EphemeralKeyBytes(decode(&action.ephemeral_key)?);
                let ciphertext: [u8; ENC_CIPHERTEXT_SIZE] = decode(&action.enc_ciphertext)?;
                let compact = CompactAction::from_parts(
                    nf,
                    cmx,
                    epk.clone(),
                    ciphertext[..52]
                        .try_into()
                        .expect("fixed ciphertext length"),
                );
                let output = EncryptedOutput {
                    cmx,
                    epk,
                    ciphertext: orchard::note_encryption::NoteBytesData(ciphertext),
                };
                if let Some((i, _)) = watched.remove(&nf_bytes) {
                    let note = &mut state.notes[i];
                    note.spent_height = Some(block.height);
                    note.spent_txid = Some(tx.txid.clone());
                    note.witness_hex = None;
                }
                let node = MerkleHashOrchard::from_cmx(&cmx);
                let position = u32::try_from(tree.size()).map_err(|_| "Ironwood tree full")?;
                tree.append(node).map_err(|_| "Ironwood tree full")?;
                for (_, witness) in watched.values_mut() {
                    witness.append(node).map_err(|_| "Ironwood witness full")?;
                }
                let domain = IronwoodDomain::for_compact_action(&compact);
                let found = ivks.iter().find_map(|(scope, ivk)| {
                    try_note_decryption(&domain, ivk, &output)
                        .map(|(note, _, memo)| (*scope, note, memo))
                });
                if let Some((scope, note, memo)) = found {
                    let value = note.value().inner();
                    zat(value)?;
                    if value == 0 {
                        continue;
                    } // Dummy change neither adds funds nor belongs in history.
                    let end = memo.iter().rposition(|&x| x != 0).map_or(0, |i| i + 1);
                    // Non-text encodings (e.g. the standard 0xf6 empty memo) must not hide a valid note.
                    let memo = std::str::from_utf8(&memo[..end]).ok().map(str::to_owned);
                    let nf = note.nullifier(&fvk).to_bytes();
                    if watched
                        .insert(
                            nf,
                            (
                                state.notes.len(),
                                Witness::from_tree(tree.clone())
                                    .ok_or("Could not create witness")?,
                            ),
                        )
                        .is_some()
                    {
                        return Err("Duplicate decrypted note nullifier");
                    }
                    state.notes.push(Record {
                        txid: tx.txid.clone(),
                        action_idx: action_idx as u32,
                        height: block.height,
                        position,
                        value_zat: value,
                        rseed_hex: hex::encode(note.rseed().as_bytes()),
                        rho_hex: hex::encode(note.rho().to_bytes()),
                        diversifier_hex: hex::encode(note.recipient().diversifier().as_array()),
                        scope,
                        nullifier_hex: hex::encode(nf),
                        memo,
                        spent_height: None,
                        spent_txid: None,
                        witness_hex: None,
                    });
                }
            }
        }
        state.synced_height = block.height;
        state.synced_hash = block.hash;
    }
    let mut tree_data = Vec::new();
    write_commitment_tree(&tree, &mut tree_data).map_err(|_| "Could not encode Ironwood tree")?;
    state.tree_hex = hex::encode(tree_data);
    state.fvk_hex = fvk_hex.to_ascii_lowercase();
    let mut balance = 0;
    for (_, (i, witness)) in watched {
        let mut data = Vec::new();
        write_incremental_witness(&witness, &mut data)
            .map_err(|_| "Could not encode Ironwood witness")?;
        state.notes[i].witness_hex = Some(hex::encode(data));
        balance = sum(balance, state.notes[i].value_zat)?;
    }
    let state_json = if state.synced_height == 0 {
        String::new()
    } else {
        serde_json::to_string(&state).map_err(|_| "Could not serialize Ironwood state")?
    };
    // Do not duplicate the private note secrets and witnesses in UI-specific projections.
    let history = state
        .notes
        .iter()
        .cloned()
        .map(|mut note| {
            note.witness_hex = None;
            note.rseed_hex.clear();
            note.rho_hex.clear();
            note.diversifier_hex.clear();
            note
        })
        .collect::<Vec<_>>();
    let unspent_notes = history
        .iter()
        .filter(|n| n.spent_height.is_none())
        .cloned()
        .collect();
    Ok(ScanResult {
        reorg_detected: false,
        state_json: Some(state_json),
        synced_height: state.synced_height,
        synced_hash: state.synced_hash,
        shielded_balance_zat: balance,
        tree_root_hex: hex::encode(tree.root().to_bytes()),
        tree_size: tree.size(),
        unspent_notes,
        history,
    })
}

#[derive(Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Shield,
    Private,
    Unshield,
}
#[derive(Deserialize)]
pub struct Request {
    network: String,
    index: u32,
    tip_height: u32,
    destination: String,
    amount_zat: u64,
    mode: Mode,
    #[serde(default)]
    utxos: Vec<Utxo>,
    #[serde(default)]
    memo: String,
    #[serde(default)]
    state_json: String,
}
impl Request {
    pub fn deserialize(text: &str) -> Result<Self> {
        if text.len() > 2 * MAX_STATE + 4 * 1024 * 1024 {
            return Err("Ironwood request too large");
        }
        serde_json::from_str(text).map_err(|_| "Invalid Ironwood request JSON")
    }
}
enum Destination {
    Shielded(orchard::Address),
    Transparent(TransparentAddress),
}
struct Plan<'a> {
    network: TensorCashNetwork,
    destination: Destination,
    quote: Quote,
    coins: Vec<(&'a Utxo, TxId)>,
    notes: Vec<Record>,
    state: ShieldedState,
    memo: MemoBytes,
}
fn logical_fee(t_in: usize, t_out: usize, z_in: usize, z_out: usize) -> u64 {
    // Inputs and outputs are P2PKH (one logical action each, including TEX).
    MARGINAL * GRACE_ACTIONS.max(t_in.max(t_out) + GRACE_ACTIONS.max(z_in.max(z_out))) as u64
}
fn plan(request: &Request) -> Result<Plan<'_>> {
    let network: TensorCashNetwork = request.network.parse()?;
    network.checked_target(request.tip_height)?;
    if request.index >= (1 << 31) {
        return Err("Invalid address index");
    }
    zat(request.amount_zat)?;
    if request.memo.len() > 512 {
        return Err("Memo exceeds 512 UTF-8 bytes");
    }
    if request.mode == Mode::Unshield && !request.memo.is_empty() {
        return Err("Cannot attach a memo to a transparent output");
    }
    let memo = if request.memo.is_empty() {
        MemoBytes::empty()
    } else {
        MemoBytes::from_bytes(request.memo.as_bytes()).map_err(|_| "Invalid memo")?
    };
    let destination = match request.mode {
        Mode::Shield | Mode::Private => {
            Destination::Shielded(shielded_recipient(&request.destination, network)?)
        }
        Mode::Unshield => Destination::Transparent(recipient(&request.destination, network)?),
    };
    let mut state = ShieldedState::default();
    let mut coins = vec![];
    let mut notes = vec![];
    let mut immature_zat = 0;
    let (fee_zat, change_zat, max_zat) = if request.mode == Mode::Shield {
        let (mut eligible, immature) = eligible_coins(&request.utxos, request.tip_height)?;
        immature_zat = immature;
        eligible.truncate(MAX_SELECTED);
        let mut total = 0;
        let mut picked = None;
        let mut max_zat = 0;
        for (i, (u, _)) in eligible.iter().enumerate() {
            total = sum(total, u.satoshis)?;
            // 0 versus 1 transparent output never changes the count when there is >=1 input.
            let f = logical_fee(i + 1, 1, 0, 1);
            if let Some(net) = total.checked_sub(f) {
                max_zat = max_zat.max(net);
                if picked.is_none() && request.amount_zat > 0 && net >= request.amount_zat {
                    let change = net - request.amount_zat;
                    picked = Some((
                        i + 1,
                        f + if change < MARGINAL { change } else { 0 },
                        if change < MARGINAL { 0 } else { change },
                    ));
                }
            }
        }
        if request.amount_zat == 0 {
            (0, 0, max_zat)
        } else {
            let (n, fee, change) =
                picked.ok_or("Insufficient mature funds for amount and Ironwood fee")?;
            eligible.truncate(n);
            coins = eligible;
            (fee, change, max_zat)
        }
    } else {
        state = ShieldedState::load(&request.state_json)?;
        if state.synced_height != request.tip_height || state.synced_height == 0 {
            return Err("Sync Ironwood to the current tip before spending");
        }
        let mut eligible: Vec<_> = state
            .notes
            .iter()
            .filter(|n| n.spent_height.is_none())
            .collect();
        eligible.sort_unstable_by_key(|n| (std::cmp::Reverse(n.value_zat), n.position));
        let mut total = 0;
        let mut picked = None;
        let mut max_zat = 0;
        for (i, n) in eligible.into_iter().take(MAX_ACTIONS).enumerate() {
            total = sum(total, n.value_zat)?;
            let f = match request.mode {
                Mode::Private => logical_fee(0, 0, i + 1, 2),
                Mode::Unshield => logical_fee(0, 1, i + 1, 1),
                _ => unreachable!(),
            };
            if picked.is_none() && request.amount_zat > 0 {
                notes.push(n.clone());
            }
            if let Some(net) = total.checked_sub(f) {
                max_zat = max_zat.max(net);
                if picked.is_none() && request.amount_zat > 0 && net >= request.amount_zat {
                    picked = Some((f, net - request.amount_zat));
                }
            }
        }
        if request.amount_zat == 0 {
            (0, 0, max_zat)
        } else {
            let (fee, change) = picked
                .ok_or("Insufficient Ironwood funds for amount and fee (or note limit exceeded)")?;
            (fee, change, max_zat)
        }
    };
    Ok(Plan {
        network,
        destination,
        quote: Quote {
            fee_zat,
            change_zat,
            immature_zat,
            max_zat,
        },
        coins,
        notes,
        state,
        memo,
    })
}
pub fn estimate(request: &Request) -> Result<Quote> {
    Ok(plan(request)?.quote)
}

pub fn warmup() {
    cached_orchard_proving_key(orchard::circuit::OrchardCircuitVersion::PostNu6_3);
}

pub fn sign(phrase: &str, request: &Request, rng_seed: &[u8]) -> Result<SignedTx> {
    if request.amount_zat == 0 {
        return Err("Amount must be positive");
    }
    let plan = plan(request)?;
    let network = plan.network;
    let target = network.checked_target(request.tip_height)?;
    let expiry = request
        .tip_height
        .checked_add(40)
        .filter(|h| *h <= MAX_EXPIRY)
        .ok_or("Invalid expiry height")?;
    let rng_seed = Zeroizing::new(
        <[u8; 32]>::try_from(rng_seed).map_err(|_| "Expected 32 bytes of RNG seed")?,
    );
    let sk = spending_key(phrase, network, request.index)?;
    let fvk = FullViewingKey::from(&sk);
    let mut set = TransparentSigningSet::new();
    let shield = request.mode == Mode::Shield;
    if !shield
        && !plan
            .state
            .fvk_hex
            .eq_ignore_ascii_case(&hex::encode(fvk.to_bytes()))
    {
        return Err("Ironwood state is not for this signing account");
    }
    let root = if shield {
        None
    } else {
        Some(plan.state.tree()?.root())
    };
    let ironwood_anchor = Some(root.map(Anchor::from).unwrap_or_else(Anchor::empty_tree));
    let mut builder = Builder::new(
        network,
        target,
        BuildConfig::Standard {
            sapling_anchor: None,
            orchard_anchor: None,
            ironwood_anchor,
            orchard_padding: BundlePadding::DEFAULT,
            ironwood_padding: BundlePadding::DEFAULT,
        },
    )
    .with_expiry_height(expiry.into());
    builder
        .propose_version::<Infallible>(TxVersion::V7)
        .map_err(|_| "V7 unavailable")?;
    if shield {
        let mut tsk = key(phrase, network, request.index)?;
        let pubkey = set.add_key(tsk);
        tsk.non_secure_erase();
        let mine = TransparentAddress::from_pubkey(&pubkey);
        let TransparentAddress::PublicKeyHash(my_hash) = mine else {
            return Err("Unexpected public key format");
        };
        let expected_script = format!("76a914{}88ac", hex::encode(my_hash));
        for (u, id) in plan.coins {
            if !u.script_hex.eq_ignore_ascii_case(&expected_script) {
                return Err("UTXO does not belong to this wallet address");
            }
            builder
                .add_transparent_p2pkh_input(
                    pubkey,
                    OutPoint::new(*id.as_ref(), u.vout),
                    TxOut::new(zat(u.satoshis)?, mine.script().into()),
                )
                .map_err(|_| "Unsupported UTXO script")?;
        }
        if plan.quote.change_zat > 0 {
            builder
                .add_transparent_output(&mine, zat(plan.quote.change_zat)?)
                .map_err(|_| "Invalid transparent change")?;
        }
    } else {
        for r in plan.notes {
            let note = r.to_note(&fvk)?;
            let witness = r.to_witness()?;
            if Some(witness.root()) != root {
                return Err("Stale Ironwood witness");
            }
            let path = witness.path().ok_or("Missing validated Merkle path")?;
            let path = MerklePath::from(path);
            builder
                .add_ironwood_spend::<Infallible>(fvk.clone(), note, path)
                .map_err(|_| "Ironwood note and witness do not match anchor")?;
        }
        if plan.quote.change_zat > 0 {
            builder
                .add_ironwood_output::<Infallible>(
                    Some(fvk.to_ovk(Scope::Internal)),
                    fvk.address_at(0u32, Scope::Internal),
                    zat(plan.quote.change_zat)?,
                    MemoBytes::empty(),
                )
                .map_err(|_| "Invalid Ironwood change")?;
        }
    }
    match plan.destination {
        Destination::Shielded(address) => builder
            .add_ironwood_output::<Infallible>(
                Some(fvk.to_ovk(Scope::External)),
                address,
                zat(request.amount_zat)?,
                plan.memo,
            )
            .map_err(|_| "Invalid Ironwood output")?,
        Destination::Transparent(address) => builder
            .add_transparent_output(&address, zat(request.amount_zat)?)
            .map_err(|_| "Invalid transparent output")?,
    }
    let saks = if shield {
        vec![]
    } else {
        vec![SpendAuthorizingKey::from(&sk)]
    };
    let built = builder
        .build(
            &set,
            &NoPqKeys,
            &[],
            &saks,
            ChaCha20Rng::from_seed(*rng_seed),
            &TransparentOnly,
            &TransparentOnly,
            &fixed::FeeRule::non_standard(zat(plan.quote.fee_zat)?),
        )
        .map_err(|_| "Canonical V7 builder rejected Ironwood transaction")?;
    let tx = built.transaction();
    let mut raw = Vec::new();
    tx.write(&mut raw)
        .map_err(|_| "Ironwood V7 serialization failed")?;
    if raw.len() > 100 * 1024 {
        return Err("Transaction exceeds the gateway size limit");
    }
    let mut bytes = raw.as_slice();
    let parsed =
        Transaction::read(&mut bytes, BranchId::Nu8).map_err(|_| "Ironwood V7 read-back failed")?;
    if !bytes.is_empty() || parsed.txid() != tx.txid() || parsed.version() != TxVersion::V7 {
        return Err("Ironwood V7 read-back mismatch");
    }
    Ok(SignedTx {
        txid_hex: tx.txid().to_string(),
        raw_tx_hex: hex::encode(raw),
        fee_zat: plan.quote.fee_zat,
        change_zat: plan.quote.change_zat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchard::note_encryption::IronwoodNoteEncryption;
    use serde_json::{Value, json};
    use zcash_note_encryption::Domain;

    fn fixture() -> (String, FullViewingKey, String) {
        let phrase = generate(&[11; 32]).unwrap();
        let fvk =
            FullViewingKey::from(&spending_key(&phrase, TensorCashNetwork::Regtest, 0).unwrap());
        let addr = account(&phrase, TensorCashNetwork::Regtest, 0).unwrap().0;
        (phrase, fvk, addr)
    }
    #[test]
    fn zip32_and_receivers() {
        let (phrase, fvk, addr) = fixture();
        let (_, _, ua) = unified::Address::decode(&addr).unwrap();
        assert_eq!(
            ua.items(),
            vec![unified::Receiver::Orchard(
                fvk.address_at(0u32, Scope::External).to_raw_address_bytes()
            )]
        );
        assert!(addr.starts_with("utest1"));
        assert_eq!(
            account(&phrase, TensorCashNetwork::Testnet0, 0).unwrap().0,
            addr
        );
        assert_ne!(
            account(&phrase, TensorCashNetwork::Testnet0, 1).unwrap().0,
            addr
        );
        let main = account(&phrase, TensorCashNetwork::Mainnet, 0).unwrap().0;
        assert!(main.starts_with("u1"));
        assert!(shielded_recipient(&addr, TensorCashNetwork::Mainnet).is_err());
        let sapling_only = unified::Address::try_from_items(
            unified::Revision::R0,
            vec![unified::Uitem::Data(unified::Receiver::Sapling([1; 43]))],
        )
        .unwrap();
        assert!(
            shielded_recipient(
                &sapling_only.encode(&NetworkType::Test),
                TensorCashNetwork::Testnet0
            )
            .is_err()
        );
    }
    fn action(
        fvk: &FullViewingKey,
        scope: Scope,
        nf: [u8; 32],
        amount: u64,
        memo: &[u8],
    ) -> (Note, Value) {
        let rho = Rho::from_bytes(&nf).unwrap();
        let note = (0..=255)
            .find_map(|b| {
                let rseed = Option::from(RandomSeed::from_bytes([b; 32], &rho))?;
                Option::from(Note::from_parts(
                    fvk.address_at(0u32, scope),
                    NoteValue::from_raw(amount),
                    rho,
                    rseed,
                    NoteVersion::V3,
                ))
            })
            .unwrap();
        let mut bytes = [0; 512];
        bytes[..memo.len()].copy_from_slice(memo);
        let enc = IronwoodNoteEncryption::new(Some(fvk.to_ovk(scope)), note, bytes);
        let cmx = ExtractedNoteCommitment::from(note.commitment());
        let action = json!({"nullifier": hex::encode(nf), "cmx": hex::encode(cmx.to_bytes()),
            "ephemeral_key": hex::encode(IronwoodDomain::epk_bytes(enc.epk()).0), "enc_ciphertext": hex::encode(enc.encrypt_note_plaintext().0)});
        (note, action)
    }
    fn batch(height: u32, prev: &str, hash: &str, actions: Vec<Value>) -> String {
        json!({"tip_height":height,"from":height,"to":height,"start_prev_hash":prev,"end_hash":hash,
            "blocks":[{"height":height,"hash":hash,"prev_hash":prev,"txs":[{"txid":"fb".repeat(32),"actions":actions}]}]}).to_string()
    }
    #[test]
    fn scans_external_internal_and_tracks_witness_nullifier_reorg() {
        let (_, fvk, _) = fixture();
        let fvk_hex = hex::encode(fvk.to_bytes());
        let (external, a) = action(&fvk, Scope::External, [0; 32], 50_000, "привет".as_bytes());
        let h1 = "aa".repeat(32);
        let first = scan("", &fvk_hex, &batch(1, &"00".repeat(32), &h1, vec![a])).unwrap();
        assert_eq!(first.unspent_notes[0].memo.as_deref(), Some("привет"));
        let state = first.state_json.unwrap();
        let nf = external.nullifier(&fvk).to_bytes();
        let (_, b) = action(&fvk, Scope::Internal, nf, 28_000, &[]);
        let (_, c) = action(&fvk, Scope::External, [1; 32], 3_000, &[0xff]);
        let h2 = "bb".repeat(32);
        let second = scan(&state, &fvk_hex, &batch(2, &h1, &h2, vec![b.clone(), c])).unwrap();
        assert!(matches!(second.unspent_notes[0].scope, NoteScope::Internal));
        assert_eq!(second.unspent_notes[1].memo, None);
        assert_eq!(second.history[0].spent_height, Some(2));
        assert_eq!(second.tree_size, 3);
        assert_eq!(second.shielded_balance_zat, 31_000);
        let loaded = ShieldedState::load(&second.state_json.unwrap()).unwrap();
        for n in loaded.notes.iter().filter(|n| n.spent_height.is_none()) {
            let w = n.to_witness().unwrap();
            let root = loaded.tree().unwrap().root();
            let cmx = ExtractedNoteCommitment::from(n.to_note(&fvk).unwrap().commitment());
            assert_eq!(w.root(), root);
            assert_eq!(
                MerklePath::from(w.path().unwrap()).root(cmx),
                Anchor::from(root)
            );
        }
        let reorg = scan(&state, &fvk_hex, &batch(2, &"cc".repeat(32), &h2, vec![b])).unwrap();
        assert!(reorg.reorg_detected && reorg.state_json.is_none());
    }
    #[test]
    fn zip317_padding_and_modes() {
        assert_eq!(logical_fee(1, 1, 0, 1), 3000);
        assert_eq!(logical_fee(0, 0, 1, 2), 2000);
        assert_eq!(logical_fee(0, 1, 1, 1), 3000);
        assert_eq!(logical_fee(0, 1, 3, 1), 4000);
        let (phrase, fvk, addr) = fixture();
        let (_, a) = action(&fvk, Scope::External, [0; 32], 50_000, &[]);
        let first = scan(
            "",
            &hex::encode(fvk.to_bytes()),
            &batch(1, &"00".repeat(32), &"aa".repeat(32), vec![a]),
        )
        .unwrap();
        let mut r = Request {
            network: "regtest".into(),
            index: 0,
            tip_height: 1,
            destination: addr,
            amount_zat: 20_000,
            mode: Mode::Private,
            utxos: vec![],
            memo: String::new(),
            state_json: first.state_json.unwrap(),
        };
        let q = estimate(&r).unwrap();
        assert_eq!((q.fee_zat, q.change_zat), (2000, 28000));
        r.mode = Mode::Unshield;
        r.destination = derive(&phrase, TensorCashNetwork::Regtest, 0)
            .unwrap()
            .tex_address;
        let q = estimate(&r).unwrap();
        assert_eq!((q.fee_zat, q.change_zat), (3000, 27000));
        r.mode = Mode::Shield;
        r.destination = account(&phrase, TensorCashNetwork::Regtest, 0).unwrap().0;
        r.tip_height = 102;
        r.utxos.push(Utxo {
            txid: "03".repeat(32),
            vout: 0,
            satoshis: 25_000,
            height: 3,
            confirmations: 100,
            script_hex: String::new(),
            is_coinbase: true,
            spendable: true,
        });
        let q = estimate(&r).unwrap();
        assert_eq!((q.fee_zat, q.change_zat), (3000, 2000));
        r.memo = "я".repeat(257);
        assert!(estimate(&r).is_err());
    }
}
