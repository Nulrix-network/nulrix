use super::*;

const MAX_INPUTS: usize = 128;
const SHIELDED_NOTE: &str = "Shielded Ironwood addresses are private on-chain. Balances and memos can only be decrypted locally with the wallet Viewing Key (ivk).";
#[derive(Debug, PartialEq, Eq)]
enum Lookup {
    Height(u32),
    Hash(String),
    Transparent,
    Shielded,
}
fn classify(q: &str) -> Option<Lookup> {
    if q.is_empty() || q.len() > 512 || !q.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    if is_hash(q) {
        return Some(Lookup::Hash(q.to_ascii_lowercase()));
    }
    if q.bytes().all(|b| b.is_ascii_digit()) {
        return q.parse().ok().map(Lookup::Height);
    }
    if q.starts_with("utest1") || q.starts_with("u1") {
        return Some(Lookup::Shielded);
    }
    if q.starts_with("tm") || q.starts_with("textest1") {
        return Some(Lookup::Transparent);
    }
    None
}

pub(super) async fn search(
    State(a): State<App>,
    Path(q): Path<String>,
) -> Result<Json<Value>, DashError> {
    resolve(&a, &q).await.map(Json)
}
async fn resolve(a: &App, q: &str) -> Result<Value, DashError> {
    let d = &a.dashboard;
    match classify(q).ok_or(DashError::NotFound)? {
        Lookup::Shielded => Ok(json!({"kind":"shielded_address","note":SHIELDED_NOTE})),
        Lookup::Height(h) => {
            if u64::from(h) > d.tip(a).await?.height {
                return Err(DashError::NotFound);
            }
            block(a, &hash_at(a, h.into()).await?).await
        }
        Lookup::Hash(h) => match block(a, &h).await {
            Err(DashError::NotFound) => transaction(a, &h).await,
            other => other,
        },
        Lookup::Transparent => transparent(a, q).await,
    }
}
async fn block(a: &App, h: &str) -> Result<Value, DashError> {
    let b = a.dashboard.block(a, h).await?;
    let mut row = a.dashboard.block_row(a, &b).await.map_err(|e| {
        if e == DashError::NotFound {
            DashError::Upstream("cannot read parent block")
        } else {
            e
        }
    })?;
    let extra = row.as_object_mut().expect("block row object");
    extra.extend([
        ("kind".into(), json!("block")),
        ("previous_hash".into(), json!(b.previous_hash)),
        ("version".into(), json!(b.version)),
        ("merkle_root".into(), json!(b.merkle_root)),
        ("nonce".into(), json!(b.nonce)),
        ("txids".into(), json!(b.txids)),
    ]);
    Ok(row)
}
const TX_ERROR: DashError = DashError::Upstream("invalid transaction metadata");
fn output_amounts(tx: &Value) -> Option<u64> {
    tx["vout"]
        .as_array()?
        .iter()
        .try_fold(0u64, |total, o| total.checked_add(o["valueZat"].as_u64()?))
}
fn parent_index(input: &Value) -> Option<(String, usize)> {
    Some((
        hash(&input["txid"])?,
        usize::try_from(input["vout"].as_u64()?).ok()?,
    ))
}
fn parent_amount(parent: &Value, index: usize) -> Option<u64> {
    let o = parent["vout"].as_array()?.get(index)?;
    if o["n"].as_u64()? != index as u64 {
        return None;
    }
    o["valueZat"].as_u64()
}
async fn transaction(a: &App, h: &str) -> Result<Value, DashError> {
    let tx = a
        .rpc_detail("getrawtransaction", json!([h, 1]))
        .await
        .map_err(|e| {
            if e.not_found() {
                DashError::NotFound
            } else {
                DashError::Upstream("cannot read transaction")
            }
        })?;
    if hash(&tx["txid"]).as_deref() != Some(h) {
        return Err(TX_ERROR);
    }
    let inputs = tx["vin"].as_array().ok_or(TX_ERROR)?;
    let coinbase = tx["coinbase"].is_object() || inputs.iter().any(|i| i.get("coinbase").is_some());
    let mut vin_zat = 0u64;
    if !coinbase {
        if inputs.len() > MAX_INPUTS {
            return Err(DashError::Upstream(
                "transaction input lookup budget exceeded",
            ));
        }
        let mut parents = HashMap::new();
        for input in inputs {
            let (id, n) = parent_index(input).ok_or(TX_ERROR)?;
            let prev = match parents.entry(id) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let r = a
                        .rpc_call("getrawtransaction", json!([e.key(), 1]))
                        .await
                        .map_err(|_| DashError::Upstream("cannot read previous transaction"))?;
                    if hash(&r["txid"]).as_ref() != Some(e.key()) {
                        return Err(TX_ERROR);
                    }
                    e.insert(r)
                }
            };
            vin_zat = vin_zat
                .checked_add(parent_amount(prev, n).ok_or(TX_ERROR)?)
                .ok_or(TX_ERROR)?;
        }
    }
    let actions = &tx["ironwood"]["actions"];
    let count = if tx["ironwood"].is_null() {
        0
    } else {
        actions.as_array().ok_or(TX_ERROR)?.len()
    };
    let blockhash = if tx["blockhash"].is_null() {
        None
    } else {
        Some(hash(&tx["blockhash"]).ok_or(TX_ERROR)?)
    };
    let height = blockhash
        .as_ref()
        .map(|_| tx["height"].as_u64().ok_or(TX_ERROR))
        .transpose()?;
    Ok(
        json!({"kind":"tx","txid":h,"version":tx["version"].as_u64().ok_or(TX_ERROR)?,"blockhash":blockhash,
        "height":height,"confirmations":tx["confirmations"].as_i64().unwrap_or(0),"is_coinbase":coinbase,
        "vin_zat":vin_zat,"vout_zat":output_amounts(&tx).ok_or(TX_ERROR)?,"ironwood_actions_count":count}),
    )
}
async fn transparent(a: &App, q: &str) -> Result<Value, DashError> {
    let (indexed, _) = address(q, &a.network).map_err(|_| DashError::NotFound)?;
    let tip = a.dashboard.tip(a).await?;
    let (utxos, ids) = tokio::join!(
        a.utxos(&indexed, tip.height),
        a.rpc_call("getaddresstxids", json!([{"addresses":[indexed]}]))
    );
    let err = DashError::Upstream("cannot read address index");
    let mut spendable = 0u64;
    let mut immature = 0u64;
    for u in utxos.map_err(|_| err)? {
        let bucket = if u.spendable {
            &mut spendable
        } else {
            &mut immature
        };
        *bucket = bucket.checked_add(u.satoshis).ok_or(err)?;
    }
    let txids = ids
        .map_err(|_| err)?
        .as_array()
        .ok_or(err)?
        .iter()
        .rev()
        .take(25)
        .map(hash)
        .collect::<Option<Vec<_>>>()
        .ok_or(err)?;
    Ok(
        json!({"kind":"address","address":q,"balance_zat":spendable.checked_add(immature).ok_or(err)?,
        "spendable_zat":spendable,"immature_zat":immature,"txids":txids}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_queries_are_bounded_and_classified() {
        assert_eq!(classify("100"), Some(Lookup::Height(100)));
        assert_eq!(
            classify(&"AB".repeat(32)),
            Some(Lookup::Hash("ab".repeat(32)))
        );
        assert_eq!(classify("tmA123"), Some(Lookup::Transparent));
        assert_eq!(classify("textest1abc"), Some(Lookup::Transparent));
        assert_eq!(classify("utest1"), Some(Lookup::Shielded));
        assert_eq!(classify("u1abc"), Some(Lookup::Shielded));
        for q in [
            "",
            "1.2",
            "-1",
            "../100",
            "foo",
            "%2f",
            "4294967296",
            &"a".repeat(513),
        ] {
            assert_eq!(classify(q), None, "{q}");
        }
    }
    #[test]
    fn amounts_use_exact_integer_zat_and_checked_sums() {
        let tx = json!({"vout":[{"valueZat":3,"n":0},{"valueZat":5,"n":1}]});
        assert_eq!(output_amounts(&tx), Some(8));
        assert_eq!(parent_amount(&tx, 1), Some(5));
        assert_eq!(parent_amount(&tx, 2), None);
        assert_eq!(
            output_amounts(&json!({"vout":[{"valueZat":u64::MAX},{"valueZat":1}]})),
            None
        );
        assert_eq!(output_amounts(&json!({"vout":[{"valueZat":1.5}]})), None);
    }
}
