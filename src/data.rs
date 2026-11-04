use crate::abi::{self, fixed, hex, unhex};
use crate::chains;
use serde_json::{json, Value};

pub const MULTICALL3: &str = "0xcA11bde05977b3631167028862bE2a173976CA11";
const CHUNK: usize = 300;

fn word_u64(v: u64) -> Vec<u8> {
    let mut out = vec![0u8; 32];
    out[24..].copy_from_slice(&v.to_be_bytes());
    out
}

/// aggregate3((address,bool,bytes)[]) — tuples are framed by hand.
fn multicall_calldata(calls: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut payload = unhex(&abi::selector("aggregate3((address,bool,bytes)[])")).unwrap();
    payload.extend_from_slice(&word_u64(32));
    payload.extend_from_slice(&word_u64(calls.len() as u64));

    let mut elems: Vec<Vec<u8>> = Vec::new();
    for (target, data) in calls {
        let mut e = Vec::new();
        let mut t = [0u8; 32];
        let raw = unhex(target).unwrap();
        t[12..].copy_from_slice(&raw);
        e.extend_from_slice(&t);
        e.extend_from_slice(&word_u64(1)); // allowFailure = true
        e.extend_from_slice(&word_u64(96));
        e.extend_from_slice(&word_u64(data.len() as u64));
        e.extend_from_slice(data);
        e.resize(e.len() + (32 - data.len() % 32) % 32, 0);
        elems.push(e);
    }
    let base = 32 * calls.len();
    let mut offset = base;
    let mut head = Vec::new();
    for e in &elems {
        head.extend_from_slice(&word_u64(offset as u64));
        offset += e.len();
    }
    payload.extend_from_slice(&head);
    for e in elems {
        payload.extend_from_slice(&e);
    }
    payload
}

fn decode_results(raw: &str) -> Result<Vec<(bool, Vec<u8>)>, String> {
    let data = unhex(raw)?;
    let at = |i: usize| -> usize {
        let mut w = [0u8; 8];
        w.copy_from_slice(&data[i + 24..i + 32]);
        u64::from_be_bytes(w) as usize
    };
    let array = at(0);
    let count = at(array);
    let region = array + 32;
    let mut out = Vec::new();
    for i in 0..count {
        let elem = region + at(region + i * 32);
        let success = data[elem..elem + 32].iter().any(|b| *b != 0);
        let bytes_at = elem + at(elem + 32);
        let len = at(bytes_at);
        out.push((success, data[bytes_at + 32..bytes_at + 32 + len].to_vec()));
    }
    Ok(out)
}

pub fn aggregate(chain: &str, calls: &[(String, Vec<u8>)]) -> Result<Vec<(bool, Vec<u8>)>, String> {
    let mut out = Vec::new();
    for batch in calls.chunks(CHUNK) {
        let data = format!("0x{}", hex(&multicall_calldata(batch)));
        let raw = chains::rpc(
            chain,
            "eth_call",
            json!([{"to": MULTICALL3, "data": data}, "latest"]),
        )?;
        out.extend(decode_results(raw.as_str().ok_or("bad multicall result")?)?);
    }
    Ok(out)
}

pub fn native_balance(chain: &str, address: &str) -> Result<Value, String> {
    let cfg = chains::chain(chain)?;
    let raw = chains::rpc(chain, "eth_getBalance", json!([address, "latest"]))?;
    let wei = chains::hex_u128(&raw);
    Ok(json!({
        "chain": chain,
        "address": address,
        "raw": wei.to_string(),
        "amount": format!("{:.8}", wei as f64 / 1e18),
        "symbol": cfg.native,
    }))
}

pub fn token_balances(chain: &str, address: &str) -> Result<Value, String> {
    let cfg = chains::chain(chain)?;
    let rows = match cfg.indexer {
        Some(_) => indexer_tokens(chain, address)?,
        None => list_tokens(chain, address)?,
    };
    Ok(json!({
        "chain": chain,
        "address": address,
        "count": rows.len(),
        "source": if cfg.indexer.is_some() { "blockscout" } else { "coingecko-list+multicall3" },
        "tokens": rows,
    }))
}

fn indexer_tokens(chain: &str, address: &str) -> Result<Vec<Value>, String> {
    let body = chains::indexer(chain, &format!("/addresses/{address}/token-balances"))?;
    let items = body.as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for item in items {
        let token = item.get("token").cloned().unwrap_or(Value::Null);
        let raw: num_bigint::BigUint = item
            .get("value")
            .and_then(|v| v.as_str())
            .and_then(|v| v.parse().ok())
            .unwrap_or_default();
        if raw == num_bigint::BigUint::default() {
            continue;
        }
        let decimals = token.get("decimals").and_then(|d| d.as_str()).and_then(|d| d.parse().ok()).unwrap_or(18u32);
        out.push(json!({
            "token": token.get("address_hash").cloned().unwrap_or(Value::Null),
            "symbol": token.get("symbol").cloned().unwrap_or(Value::Null),
            "name": token.get("name").cloned().unwrap_or(Value::Null),
            "decimals": decimals,
            "raw": raw.to_string(),
            "amount": abi::fixed(&Value::String(raw.to_string()), decimals),
            "reputation": token.get("reputation").cloned().unwrap_or(Value::Null),
        }));
    }
    Ok(out)
}

fn list_tokens(chain: &str, address: &str) -> Result<Vec<Value>, String> {
    let url = format!("https://tokens.coingecko.com/{chain}/all.json");
    let body: Value = ureq::get(&url)
        .set("User-Agent", "evm-mcp/1.0")
        .timeout(std::time::Duration::from_secs(45))
        .call()
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let tokens = body.get("tokens").and_then(|t| t.as_array()).cloned().unwrap_or_default();
    let calls: Vec<(String, Vec<u8>)> = tokens
        .iter()
        .filter_map(|t| t.get("address").and_then(|a| a.as_str()))
        .filter_map(|a| {
            abi::calldata("balanceOf(address)", &[json!(address)])
                .ok()
                .map(|cd| (a.to_string(), unhex(&cd).unwrap()))
        })
        .collect();
    let results = aggregate(chain, &calls)?;
    let mut out = Vec::new();
    for (token, (ok, data)) in tokens.iter().zip(results) {
        if !ok || data.len() != 32 {
            continue;
        }
        let raw = num_bigint::BigUint::from_bytes_be(&data);
        if raw == num_bigint::BigUint::default() {
            continue;
        }
        let decimals = token.get("decimals").and_then(|d| d.as_u64()).unwrap_or(18) as u32;
        out.push(json!({
            "token": token.get("address").cloned().unwrap_or(Value::Null),
            "symbol": token.get("symbol").cloned().unwrap_or(Value::Null),
            "name": token.get("name").cloned().unwrap_or(Value::Null),
            "decimals": decimals,
            "raw": raw.to_string(),
            "amount": abi::fixed(&Value::String(raw.to_string()), decimals),
        }));
    }
    out.sort_by(|a, b| {
        let f = |v: &Value| v["raw"].as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        f(b).partial_cmp(&f(a)).unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(out)
}

pub fn nft_holdings(chain: &str, address: &str, limit: usize) -> Result<Value, String> {
    let body = chains::indexer(chain, &format!("/addresses/{address}/nft?type=ERC-721%2CERC-1155"))?;
    let items = body.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
    let rows: Vec<Value> = items
        .iter()
        .take(limit)
        .map(|it| {
            let token = it.get("token").cloned().unwrap_or(Value::Null);
            let metadata = it.get("metadata").cloned().unwrap_or(Value::Null);
            json!({
                "contract": token.get("address_hash").cloned().unwrap_or(Value::Null),
                "name": token.get("name").cloned().unwrap_or_else(|| metadata.get("name").cloned().unwrap_or(Value::Null)),
                "symbol": token.get("symbol").cloned().unwrap_or(Value::Null),
                "type": it.get("token_type").cloned().unwrap_or(Value::Null),
                "token_id": it.get("id").cloned().unwrap_or(Value::Null),
                "image_url": metadata.get("image").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(json!({
        "chain": chain,
        "address": address,
        "count": rows.len(),
        "has_more": body.get("next_page_params").map(|p| !p.is_null()).unwrap_or(false),
        "nfts": rows,
    }))
}

pub fn tx_history(chain: &str, address: &str, limit: usize) -> Result<Value, String> {
    let body = chains::indexer(chain, &format!("/addresses/{address}/transactions"))?;
    let items = body.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
    let rows: Vec<Value> = items
        .iter()
        .take(limit)
        .map(|tx| {
            let value: u128 = tx.get("value").and_then(|v| v.as_str()).and_then(|v| v.parse().ok()).unwrap_or(0);
            json!({
                "hash": tx.get("hash").cloned().unwrap_or(Value::Null),
                "block": tx.get("block_number").cloned().unwrap_or(Value::Null),
                "timestamp": tx.get("timestamp").cloned().unwrap_or(Value::Null),
                "from": tx.get("from").and_then(|f| f.get("hash")).cloned().unwrap_or(Value::Null),
                "to": tx.get("to").and_then(|f| f.get("hash")).cloned().unwrap_or(Value::Null),
                "value": format!("{:.8}", value as f64 / 1e18),
                "method": tx.get("method").cloned().unwrap_or(Value::Null),
                "status": tx.get("status").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    Ok(json!({
        "chain": chain,
        "address": address,
        "count": rows.len(),
        "has_more": body.get("next_page_params").map(|p| !p.is_null()).unwrap_or(false),
        "transactions": rows,
    }))
}

pub fn contract_read(chain: &str, to: &str, sig: &str, args: &[Value], returns: Option<&str>) -> Result<Value, String> {
    let data = abi::calldata(sig, args)?;
    let raw = chains::eth_call(chain, to, &data)?;
    let mut out = json!({"chain": chain, "to": to, "signature": sig, "calldata": data, "raw": raw});
    if let Some(spec) = returns {
        match abi::decode_types(spec, &raw) {
            Ok(decoded) => {
                out["decoded"] = decoded.clone();
                if let Some(s) = decoded.as_str() {
                    if spec.starts_with("uint") {
                        out["as_ether"] = json!(format!("{:.8}", s.parse::<f64>().unwrap_or(0.0) / 1e18));
                    }
                }
            }
            Err(e) => out["decode_error"] = json!(e),
        }
    }
    Ok(out)
}

pub fn erc20_info(chain: &str, token: &str, holder: Option<&str>) -> Result<Value, String> {
    let calls = [
        ("name", "name()"),
        ("symbol", "symbol()"),
        ("decimals", "decimals()"),
        ("totalSupply", "totalSupply()"),
    ];
    let mut out = json!({"chain": chain, "address": token});
    for (field, sig) in calls {
        let data = abi::calldata(sig, &[])?;
        if let Ok(raw) = chains::eth_call(chain, token, &data) {
            let ty = if sig == "decimals()" { "uint256" } else if sig.contains("Supply") { "uint256" } else { "string" };
            if let Ok(v) = abi::one(ty, &raw) {
                out[field] = v;
            }
        }
    }
    if let Some(h) = holder {
        let data = abi::calldata("balanceOf(address)", &[json!(h)])?;
        let raw = chains::eth_call(chain, token, &data)?;
        let v = abi::one("uint256", &raw)?;
        let decimals = out.get("decimals").and_then(|d| d.as_str()).and_then(|d| d.parse::<u32>().ok()).unwrap_or(18);
        out["holder"] = json!(h);
        out["balance_raw"] = v.clone();
        out["balance"] = json!(fixed(&v, decimals));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(n: u64) -> Vec<u8> {
        let mut w = vec![0u8; 32];
        w[24..].copy_from_slice(&n.to_be_bytes());
        w
    }

    #[test]
    fn multicall_framing() {
        let calls = vec![
            ("0x0000000000000000000000000000000000000001".to_string(), vec![0x01, 0x02]),
            ("0x0000000000000000000000000000000000000002".to_string(), vec![0x03]),
        ];
        let payload = multicall_calldata(&calls);
        assert_eq!(abi::hex(&payload[..4]), abi::selector("aggregate3((address,bool,bytes)[])"));
        assert_eq!(abi::hex(&payload[4..36]), abi::hex(&word(32)));
        assert_eq!(abi::hex(&payload[36..68]), abi::hex(&word(2)));
    }

    #[test]
    fn multicall_result_decoding() {
        // (bool,bytes)[]: one success carrying 0x2a, one failure carrying nothing
        let mut elem0 = Vec::new();
        elem0.extend_from_slice(&word(1));  // success
        elem0.extend_from_slice(&word(64)); // offset to bytes
        elem0.extend_from_slice(&word(1));  // length
        let mut data_word = vec![0u8; 32];
        data_word[0] = 0x2a; // length-1 payload, left-aligned
        elem0.extend_from_slice(&data_word);
        let mut elem1 = Vec::new();
        elem1.extend_from_slice(&word(0));
        elem1.extend_from_slice(&word(64));
        elem1.extend_from_slice(&word(0));

        let region_len = 32 * 2usize;
        let mut region = Vec::new();
        region.extend_from_slice(&word(2));
        region.extend_from_slice(&word(region_len as u64));
        region.extend_from_slice(&word(region_len as u64 + elem0.len() as u64));
        region.extend_from_slice(&elem0);
        region.extend_from_slice(&elem1);

        let mut blob = word(32);
        blob.extend_from_slice(&region);
        let decoded = decode_results(&format!("0x{}", abi::hex(&blob))).unwrap();
        assert_eq!(decoded.len(), 2);
        assert!(decoded[0].0);
        assert_eq!(decoded[0].1, vec![0x2a]);
        assert!(!decoded[1].0);
        assert!(decoded[1].1.is_empty());
    }
}
