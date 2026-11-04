use crate::abi::{self, fixed, keccak, unhex};
use crate::chains;
use serde_json::{json, Value};

pub const ZCHF: &str = "0xB58E61C3098d85632Df34EecfB899A1Ed80921cB";
pub const FPS: &str = "0x1bA26788dfDe592fec8bcB0Eaff472a42BE341B2";
pub const SVZCHF: &str = "0xE5F130253fF137f9917C0107659A4c5262abf6b0";
// (module, words in savings(address))
pub const SAVINGS: [(&str, usize); 2] = [
    ("0x27d9AD987BdE08a0d083ef7e0e4043C857A17B38", 4),
    ("0x3BF301B0e2003E75A3e86AB82bD1EFF6A9dFB2aE", 2),
];
const HUB_TOPIC_V2: &str = "0xc9b570ab9d98bdf3e38a40fd71b20edafca42449f23ca51f0bdcbf40e8ffe175";
const HUB_TOPIC_V1: &str = "0x591ede549d7e337ac63249acd2d7849532b0a686377bbf0b0cca6c8abd9552f2";
const HUBS: [(&str, &str); 2] = [
    ("0xDe12B620A8a714476A97EfD14E6F7180Ca653557", HUB_TOPIC_V2),
    ("0x7546762fdb1a6d9146b33960545C3f6394265219", HUB_TOPIC_V1),
];

fn call(to: &str, sig: &str, args: &[Value]) -> Result<String, String> {
    let data = abi::calldata(sig, args)?;
    chains::eth_call("ethereum", to, &data)
}

fn try_one(to: &str, sig: &str, ty: &str, args: &[Value]) -> Option<Value> {
    call(to, sig, args).ok().and_then(|raw| abi::one(ty, &raw).ok())
}

pub fn balances(address: &str) -> Result<Value, String> {
    let zchf = try_one(ZCHF, "balanceOf(address)", "uint256", &[json!(address)]).unwrap_or(json!("0"));
    let fps = try_one(FPS, "balanceOf(address)", "uint256", &[json!(address)]).unwrap_or(json!("0"));
    let price = try_one(FPS, "price()", "uint256", &[]).unwrap_or(json!("0"));
    let supply = try_one(ZCHF, "totalSupply()", "uint256", &[]).unwrap_or(json!("0"));
    let equity = try_one(ZCHF, "equity()", "uint256", &[]).unwrap_or(json!("0"));
    let sv = try_one(SVZCHF, "balanceOf(address)", "uint256", &[json!(address)]).unwrap_or(json!("0"));

    let mut savings = Vec::new();
    for (module, _words) in SAVINGS {
        let saved = try_one(
            module,
            "savings(address)",
            "uint192,uint64,address,uint32",
            &[json!(address)],
        )
        .and_then(|v| v.as_array().and_then(|a| a.first().cloned()))
        .unwrap_or(json!("0"));
        let accrued = try_one(module, "accruedInterest(address)", "uint192", &[json!(address)])
            .unwrap_or(json!("0"));
        let total: f64 = abi::as_f64(&saved) + abi::as_f64(&accrued);
        if total > 0.0 {
            savings.push(json!({
                "module": module,
                "saved": saved,
                "accrued": accrued,
                "total": format!("{:.8}", total / 1e18),
            }));
        }
    }

    let fps_value = abi::as_f64(&fps) * abi::as_f64(&price) / 1e36;
    Ok(json!({
        "address": address,
        "zchf": fixed(&zchf, 18),
        "zchf_raw": zchf,
        "fps": fixed(&fps, 18),
        "fps_price_zchf": fixed(&price, 18),
        "fps_value_zchf": format!("{fps_value:.8}"),
        "svzchf": fixed(&sv, 18),
        "zchf_supply": format!("{:.2}", abi::as_f64(&supply) / 1e18),
        "equity_zchf": format!("{:.2}", abi::as_f64(&equity) / 1e18),
        "savings": savings,
        "contracts": {"zchf": ZCHF, "fps": FPS, "svzchf": SVZCHF},
    }))
}

fn position_addresses(owner: &str) -> Result<Vec<String>, String> {
    let topic1 = format!("0x{:0>64}", &owner.to_lowercase()[2..]);
    let mut found: Vec<String> = Vec::new();
    for (hub, topic0) in HUBS {
        let logs = chains::etherscan(
            "ethereum",
            &[
                ("module", "logs".into()),
                ("action", "getLogs".into()),
                ("fromBlock", "0".into()),
                ("toBlock", "latest".into()),
                ("address", hub.to_string()),
                ("topic0", topic0.to_string()),
                ("topic0_1_opr", "and".into()),
                ("topic1", topic1.clone()),
            ],
        )?;
        for log in logs {
            let topics = log.get("topics").and_then(|t| t.as_array()).cloned().unwrap_or_default();
            if topics.len() >= 3 {
                let raw = topics[2].as_str().unwrap_or("");
                let pos = format!("0x{}", &raw[raw.len().saturating_sub(40)..]);
                if !found.iter().any(|f| f.eq_ignore_ascii_case(&pos)) {
                    found.push(pos);
                }
            }
        }
    }
    Ok(found)
}

pub fn positions(owner: &str, limit: usize) -> Result<Value, String> {
    let candidates = position_addresses(owner)?;
    let mut rows = Vec::new();
    for pos in candidates.iter().take(limit) {
        let collateral = try_one(pos, "collateral()", "address", &[]);
        let price = try_one(pos, "price()", "uint256", &[]);
        let minted = try_one(pos, "minted()", "uint256", &[]);
        let decimals = collateral
            .as_ref()
            .and_then(|c| c.as_str())
            .and_then(|c| try_one(c, "decimals()", "uint256", &[]))
            .map(|d| abi::as_f64(&d) as u32)
            .unwrap_or(18);
        let balance = collateral
            .as_ref()
            .and_then(|c| c.as_str())
            .and_then(|c| try_one(c, "balanceOf(address)", "uint256", &[json!(pos)]));
        let price_coins = price
            .as_ref()
            .map(|p| abi::as_f64(p) / 10f64.powi(36 - decimals as i32))
            .unwrap_or(0.0);
        let collateral_amount = balance
            .as_ref()
            .map(|b| abi::as_f64(b) / 10f64.powi(decimals as i32))
            .unwrap_or(0.0);
        rows.push(json!({
            "position": pos,
            "hub": try_one(pos, "hub()", "address", &[]),
            "owner": try_one(pos, "owner()", "address", &[]),
            "collateral": collateral,
            "collateral_decimals": decimals,
            "collateral_amount": format!("{collateral_amount:.8}"),
            "zchf_per_collateral": format!("{price_coins:.8}"),
            "minted_zchf": minted.as_ref().map(|m| format!("{:.8}", abi::as_f64(m) / 1e18)),
            "collateral_value_zchf": format!("{:.8}", collateral_amount * price_coins),
        }));
    }
    Ok(json!({"address": owner, "candidates": candidates.len(), "count": rows.len(), "positions": rows}))
}

// ---------- Gnosis Pay ----------
const GP_TOPIC0: &str = "0x826ed3eaf746a69beebaed66f64721b16583074586d19a02f120b58c6d6f7af6";
const GP_FACTORIES: [&str; 3] = [
    "0x36cA30788213072bf250b787FFa7B3F2F37b2be3",
    "0x5Fc7bd3c49456F852dDC1946939876EEA7E98EED",
    "0x043d8615664484CF03922a3eD6755AC7075e1029",
];
const SENTINEL: &str = "0x0000000000000000000000000000000000000001";

fn controllers(delay: &str) -> Vec<String> {
    let data = match abi::calldata("getModulesPaginated(address,uint256)", &[json!(SENTINEL), json!(10)]) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    match chains::eth_call("gnosis", delay, &data)
        .ok()
        .and_then(|raw| abi::one("address[]", &raw).ok())
    {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

fn safe_owners(safe: &str) -> Value {
    let data = abi::calldata("getOwners()", &[]).unwrap_or_default();
    chains::eth_call("gnosis", safe, &data)
        .ok()
        .and_then(|raw| abi::one("address[]", &raw).ok())
        .unwrap_or(Value::Null)
}

fn via_history(owner: &str) -> Vec<Value> {
    let body = match chains::indexer("gnosis", &format!("/addresses/{owner}/transactions")) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let items = body.get("items").and_then(|i| i.as_array()).cloned().unwrap_or_default();
    let mut candidates: Vec<String> = Vec::new();
    for tx in items.iter().take(30) {
        if let Some(to) = tx.get("to").and_then(|t| t.get("hash")).and_then(|h| h.as_str()) {
            if !candidates.iter().any(|c| c.eq_ignore_ascii_case(to)) {
                candidates.push(to.to_string());
            }
        }
    }
    let mut out = Vec::new();
    for module in candidates {
        let members = controllers(&module);
        if !members.iter().any(|m| m.eq_ignore_ascii_case(owner)) {
            continue;
        }
        let data = abi::calldata("avatar()", &[]).unwrap_or_default();
        let safe = chains::eth_call("gnosis", &module, &data)
            .ok()
            .and_then(|raw| abi::one("address", &raw).ok())
            .unwrap_or(Value::Null);
        let safe_str = safe.as_str().unwrap_or("").to_string();
        out.push(json!({
            "safe": safe,
            "delay_module": module,
            "roles_module": Value::Null,
            "controllers": members,
            "safe_owners_field": if safe_str.is_empty() { Value::Null } else { safe_owners(&safe_str) },
            "factory": Value::Null,
            "found_via": "module call history",
        }));
    }
    out
}

pub fn gnosis_pay_lookup(owner: &str) -> Result<Value, String> {
    let topic2 = format!("0x{:0>64}", &owner.to_lowercase()[2..]);
    let mut accounts = Vec::new();
    for factory in GP_FACTORIES {
        let logs = chains::rpc(
            "gnosis",
            "eth_getLogs",
            json!([{
                "address": factory,
                "fromBlock": "0x0",
                "toBlock": "latest",
                "topics": [GP_TOPIC0, Value::Null, topic2],
            }]),
        )?;
        let list = logs.as_array().cloned().unwrap_or_default();
        for log in list {
            let data = log.get("data").and_then(|d| d.as_str()).unwrap_or("0x");
            let decoded = abi::decode_types("address,address[],address,address,address,uint256,bytes", data);
            let fields = match decoded {
                Ok(Value::Array(f)) => f,
                _ => continue,
            };
            if fields.len() < 5 {
                continue;
            }
            let account = fields[2].as_str().unwrap_or("").to_string();
            if account.is_empty() {
                continue;
            }
            let delay = fields[3].as_str().unwrap_or("").to_string();
            let members = controllers(&delay);
            accounts.push(json!({
                "safe": account,
                "delay_module": delay,
                "roles_module": fields[4],
                "controllers": members,
                "safe_owners_field": safe_owners(fields[2].as_str().unwrap_or("")),
                "factory": factory,
                "found_via": "factory logs",
            }));
        }
    }
    if accounts.is_empty() {
        accounts = via_history(owner);
    }
    let code = chains::rpc("gnosis", "eth_getCode", json!([owner, "latest"]))?;
    let code_str = code.as_str().unwrap_or("0x");
    Ok(json!({
        "owner": owner,
        "owner_is_contract": code_str != "0x" && !code_str.starts_with("0xef0100"),
        "owner_delegated_eip7702": code_str.starts_with("0xef0100"),
        "account_count": accounts.len(),
        "accounts": accounts,
        "looked_in_factories": GP_FACTORIES,
    }))
}

pub fn new_owner_topic() -> String {
    format!("0x{}", abi::hex(&keccak(b"NewOwner(bytes32,bytes32,address)")))
}

pub fn _unused(_: &[u8]) -> usize {
    unhex("00").map(|v| v.len()).unwrap_or(0)
}
