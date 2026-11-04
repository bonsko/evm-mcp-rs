use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Chain {
    pub id: u64,
    pub rpc: Vec<&'static str>,
    pub indexer: Option<&'static str>,
    pub native: &'static str,
}

pub fn chain(name: &str) -> Result<Chain, String> {
    Ok(match name {
        "ethereum" => Chain {
            id: 1,
            rpc: vec!["https://ethereum-rpc.publicnode.com", "https://eth.llamarpc.com"],
            indexer: Some("https://eth.blockscout.com/api/v2"),
            native: "ETH",
        },
        "gnosis" => Chain {
            id: 100,
            rpc: vec!["https://gnosis-rpc.publicnode.com", "https://rpc.gnosischain.com"],
            indexer: Some("https://gnosisscan.io/api/v2"),
            native: "xDAI",
        },
        "base" => Chain {
            id: 8453,
            rpc: vec!["https://base-rpc.publicnode.com", "https://mainnet.base.org"],
            indexer: None,
            native: "ETH",
        },
        other => return Err(format!("unknown chain {other}")),
    })
}


const CACHE_TTL: u64 = 3600;

fn cache_path(key: &str) -> PathBuf {
    let digest = crate::abi::hex(&crate::abi::keccak(key.as_bytes()));
    let mut dir = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()));
    dir.push(".cache/evm-mcp");
    let _ = fs::create_dir_all(&dir);
    dir.push(format!("{digest}.json"));
    dir
}

fn cache_get(key: &str) -> Option<Value> {
    let raw = fs::read_to_string(cache_path(key)).ok()?;
    let blob: Value = serde_json::from_str(&raw).ok()?;
    let stamp = blob.get("t")?.as_u64()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    if now.saturating_sub(stamp) > CACHE_TTL {
        return None;
    }
    blob.get("v").cloned()
}

fn cache_put(key: &str, value: &Value) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let blob = serde_json::json!({"t": now, "v": value});
    let _ = fs::write(cache_path(key), blob.to_string());
}

const UA: &str = "evm-mcp/1.0";
static PACER: Mutex<Option<Instant>> = Mutex::new(None);
const MIN_GAP: Duration = Duration::from_millis(100);

fn pace() {
    let mut guard = PACER.lock().unwrap();
    let now = Instant::now();
    if let Some(last) = *guard {
        if now.duration_since(last) < MIN_GAP {
            std::thread::sleep(MIN_GAP - now.duration_since(last));
        }
    }
    *guard = Some(Instant::now());
}

fn get_json(url: &str) -> Result<Value, String> {
    // Blockscout's edge throttles bursts; one patient retry is usually enough.
    for attempt in 0..3 {
        match get_json_once(url) {
            Ok(v) => return Ok(v),
            Err(e) => {
                if (e.contains("HTTP 429") || e.contains("HTTP 403")) && attempt < 2 {
                    std::thread::sleep(Duration::from_secs(5 * (attempt + 1) as u64));
                    continue;
                }
                return Err(e);
            }
        }
    }
    unreachable!()
}

fn get_json_once(url: &str) -> Result<Value, String> {
    pace();
    let resp = ureq::get(url)
        .set("User-Agent", UA)
        .set("Accept", "application/json")
        .timeout(Duration::from_secs(40))
        .call();
    match resp {
        Ok(r) => r.into_json::<Value>().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("{url}: HTTP {code} {}", body.chars().take(120).collect::<String>()))
        }
        Err(e) => Err(format!("{url}: {e}")),
    }
}

pub fn rpc(chain_name: &str, method: &str, params: Value) -> Result<Value, String> {
    let cfg = chain(chain_name)?;
    let payload = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let mut last = String::new();
    for host in &cfg.rpc {
        pace();
        let resp = ureq::post(host)
            .set("User-Agent", UA)
            .set("Content-Type", "application/json")
            .timeout(Duration::from_secs(40))
            .send_json(payload.clone());
        match resp {
            Ok(r) => {
                let body: Value = r.into_json().map_err(|e| e.to_string())?;
                if let Some(err) = body.get("error") {
                    last = format!("{method}: {}", err.get("message").unwrap_or(&json!("?")));
                    continue;
                }
                return Ok(body.get("result").cloned().unwrap_or(Value::Null));
            }
            Err(e) => last = format!("{host}: {e}"),
        }
    }
    Err(last)
}

pub fn eth_call(chain_name: &str, to: &str, data: &str) -> Result<String, String> {
    let out = rpc(chain_name, "eth_call", json!([{"to": to, "data": data}, "latest"]))?;
    out.as_str().map(|s| s.to_string()).ok_or("bad eth_call result".into())
}

pub fn hex_u128(v: &Value) -> u128 {
    match v.as_str() {
        Some(s) => {
            let s = s.strip_prefix("0x").unwrap_or(s);
            u128::from_str_radix(if s.is_empty() { "0" } else { s }, 16).unwrap_or(0)
        }
        None => v.as_u64().unwrap_or(0) as u128,
    }
}

pub fn indexer(chain_name: &str, path: &str) -> Result<Value, String> {
    let cfg = chain(chain_name)?;
    let base = cfg
        .indexer
        .ok_or_else(|| format!("{chain_name} has no keyless indexer"))?;
    get_json(&format!("{base}{path}"))
}

pub fn etherscan(chain_name: &str, params: &[(&str, String)]) -> Result<Vec<Value>, String> {
    let cfg = chain(chain_name)?;
    let base = cfg
        .indexer
        .ok_or_else(|| format!("{chain_name} has no keyless indexer"))?
        .replace("/api/v2", "/api");
    let query: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencode(v)))
        .collect();
    let url = format!("{base}?{}", query.join("&"));
    if let Some(hit) = cache_get(&url) {
        return Ok(hit.as_array().cloned().unwrap_or_default());
    }
    let mut body = get_json(&url)?;
    if body.get("message").and_then(|m| m.as_str()).map(|m| m.to_lowercase().contains("too many requests")).unwrap_or(false) {
        std::thread::sleep(Duration::from_secs(6));
        body = get_json(&url)?;
    }
    if body.get("status").and_then(|s| s.as_str()) == Some("0") {
        let message = body.get("message").and_then(|m| m.as_str()).unwrap_or("");
        if message.to_lowercase().starts_with("no ") {
            return Ok(Vec::new());
        }
        return Err(format!("{message}"));
    }
    let list = body
        .get("result")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    cache_put(&url, &Value::Array(list.clone()));
    Ok(list)
}

pub fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}
