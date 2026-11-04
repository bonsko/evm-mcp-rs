use crate::abi::{self, hex, keccak, unhex};
use crate::chains;
use serde_json::{json, Value};

pub const REGISTRY: &str = "0x00000000000C2E074eC69A0dFb2997BA6C7d2e1e";
pub const NAMEWRAPPER: &str = "0xD4416b13d2b3a9aBae7AcD5D6C2BbDBE25686401";
const ZERO: &str = "0x0000000000000000000000000000000000000000";

pub fn namehash(name: &str) -> [u8; 32] {
    let mut node = [0u8; 32];
    let name = name.trim_end_matches('.').to_lowercase();
    if name.is_empty() {
        return node;
    }
    for label in name.split('.').rev() {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&node);
        buf.extend_from_slice(&keccak(label.as_bytes()));
        node = keccak(&buf);
    }
    node
}

fn word(node: &[u8; 32]) -> Value {
    Value::String(format!("0x{}", hex(node)))
}

pub fn resolver_for(node: &[u8; 32]) -> Result<Option<String>, String> {
    let data = abi::calldata("resolver(bytes32)", &[word(node)])?;
    let out = chains::eth_call("ethereum", REGISTRY, &data)?;
    let addr = format!("0x{}", &out[out.len().saturating_sub(40)..]);
    if addr == ZERO || out.len() < 42 {
        return Ok(None);
    }
    Ok(Some(addr))
}

pub fn resolve(name: &str) -> Result<Value, String> {
    let node = namehash(name);
    let resolver = match resolver_for(&node)? {
        Some(r) => r,
        None => {
            return Ok(json!({
                "name": name, "address": Value::Null, "resolver": Value::Null,
                "note": "no resolver set — name is unregistered or has no records"
            }))
        }
    };
    let data = abi::calldata("addr(bytes32)", &[word(&node)])?;
    let out = chains::eth_call("ethereum", &resolver, &data)?;
    let addr = format!("0x{}", &out[out.len().saturating_sub(40)..]);
    let mut result = json!({"name": name, "address": Value::Null, "resolver": resolver});
    if addr != ZERO {
        result["address"] = json!(addr);
        if let Ok(back) = reverse(&addr) {
            result["reverse"] = back["name"].clone();
            let confirmed = back["name"]
                .as_str()
                .map(|n| n.eq_ignore_ascii_case(name))
                .unwrap_or(false);
            result["forward_confirmed"] = json!(confirmed);
        }
    }
    Ok(result)
}

pub fn reverse(address: &str) -> Result<Value, String> {
    let label = address.trim_start_matches("0x").to_lowercase();
    let node = namehash(&format!("{label}.addr.reverse"));
    let resolver = match resolver_for(&node)? {
        Some(r) => r,
        None => return Ok(json!({"address": address, "name": Value::Null})),
    };
    let data = abi::calldata("name(bytes32)", &[word(&node)])?;
    let out = chains::eth_call("ethereum", &resolver, &data)?;
    let name = abi::one("string", &out).unwrap_or(Value::Null);
    let name = if name.as_str().map(|s| s.is_empty()).unwrap_or(true) {
        Value::Null
    } else {
        name
    };
    Ok(json!({"address": address, "name": name}))
}

fn label_name(node: &[u8; 32]) -> Option<String> {
    let data = abi::calldata("names(bytes32)", &[word(node)]).ok()?;
    let out = chains::eth_call("ethereum", NAMEWRAPPER, &data).ok()?;
    let raw = abi::one("bytes", &out).ok()?;
    let bytes = unhex(raw.as_str()?).ok()?;
    let mut labels = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let len = bytes[i] as usize;
        if i + 1 + len > bytes.len() {
            break;
        }
        let label = String::from_utf8_lossy(&bytes[i + 1..i + 1 + len]).to_string();
        if !label.is_empty() {
            labels.push(label);
        }
        i += 1 + len;
    }
    if labels.is_empty() {
        None
    } else {
        Some(labels.join("."))
    }
}

pub fn subdomains(name: &str) -> Result<Vec<Value>, String> {
    let parent = namehash(name);
    // full 32-byte topic hash, not the 4-byte selector
    let topic0 = format!("0x{}", hex(&keccak(b"NewOwner(bytes32,bytes32,address)")));
    let topic1 = format!("0x{}", hex(&parent));
    let mut nodes: Vec<[u8; 32]> = Vec::new();
    for contract in [REGISTRY, NAMEWRAPPER] {
        let logs = chains::etherscan(
            "ethereum",
            &[
                ("module", "logs".into()),
                ("action", "getLogs".into()),
                ("fromBlock", "0".into()),
                ("toBlock", "latest".into()),
                ("address", contract.to_string()),
                ("topic0", topic0.clone()),
                ("topic0_1_opr", "and".into()),
                ("topic1", topic1.clone()),
            ],
        )?;
        for log in logs {
            let topics = log.get("topics").and_then(|t| t.as_array()).cloned().unwrap_or_default();
            if topics.len() < 3 {
                continue;
            }
            let label_hex = topics[2].as_str().unwrap_or("").trim_start_matches("0x").to_string();
            let label = match unhex(&label_hex) {
                Ok(l) => l,
                Err(_) => continue,
            };
            let mut buf = Vec::with_capacity(64);
            buf.extend_from_slice(&parent);
            buf.extend_from_slice(&label);
            let node = keccak(&buf);
            if !nodes.contains(&node) {
                nodes.push(node);
            }
        }
    }
    let mut out = Vec::new();
    for node in nodes {
        let mut address = Value::Null;
        if let Some(resolver) = resolver_for(&node)? {
            if let Ok(data) = abi::calldata("addr(bytes32)", &[word(&node)]) {
                if let Ok(raw) = chains::eth_call("ethereum", &resolver, &data) {
                    let candidate = format!("0x{}", &raw[raw.len().saturating_sub(40)..]);
                    if candidate != ZERO {
                        address = json!(candidate);
                    }
                }
            }
        }
        out.push(json!({
            "name": label_name(&node).unwrap_or_else(|| format!("0x{}…", &hex(&node)[..16])),
            "node": format!("0x{}", hex(&node)),
            "address": address,
        }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namehash_eth() {
        assert_eq!(
            hex(&namehash("eth")),
            "93cdeb708b7545dc668eb9280176169d1c33cfd8ed6f04690a0bcc88a93fc4ae"
        );
    }

    #[test]
    fn namehash_root() {
        assert_eq!(namehash(""), [0u8; 32]);
    }
}
