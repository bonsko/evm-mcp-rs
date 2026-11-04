use num_bigint::BigUint;
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};

/// keccak-256 as Ethereum uses it (not SHA3-256).
pub fn keccak(data: &[u8]) -> [u8; 32] {
    let mut h = Keccak256::new();
    h.update(data);
    h.finalize().into()
}

pub fn hex(data: &[u8]) -> String {
    let mut s = String::with_capacity(data.len() * 2);
    for b in data {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

pub fn unhex(s: &str) -> Result<Vec<u8>, String> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    if s.len() % 2 != 0 {
        return Err(format!("odd hex length: {}", s.len()));
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

pub fn selector(sig: &str) -> String {
    hex(&keccak(sig.as_bytes())[..4])
}

fn types_of(sig: &str) -> Vec<String> {
    let inner = &sig[sig.find('(').map(|i| i + 1).unwrap_or(0)..sig.rfind(')').unwrap_or(0)];
    inner
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

fn is_dynamic(t: &str) -> bool {
    t == "string" || t == "bytes" || t.ends_with("[]")
}

fn word_int(v: &BigUint) -> [u8; 32] {
    let mut out = [0u8; 32];
    let bytes = v.to_bytes_be();
    if bytes.len() > 32 {
        // callers pass balances; overflow here means a caller bug
        return out;
    }
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    out
}

fn value_to_biguint(v: &Value) -> Result<BigUint, String> {
    match v {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Ok(BigUint::from(u))
            } else {
                n.to_string().parse::<BigUint>().map_err(|e| e.to_string())
            }
        }
        Value::String(s) => s.parse::<BigUint>().map_err(|e| e.to_string()),
        _ => Err(format!("not an integer: {v}")),
    }
}

fn enc_single(t: &str, v: &Value) -> Result<[u8; 32], String> {
    let mut out = [0u8; 32];
    if t == "address" {
        let s = v.as_str().ok_or("address must be a string")?;
        let raw = unhex(s)?;
        if raw.len() != 20 {
            return Err(format!("bad address {s}"));
        }
        out[12..].copy_from_slice(&raw);
        return Ok(out);
    }
    if t == "bool" {
        out[31] = u8::from(v.as_bool().unwrap_or(false));
        return Ok(out);
    }
    if t.starts_with("uint") {
        return Ok(word_int(&value_to_biguint(v)?));
    }
    if t.starts_with("int") {
        // two's complement for negatives
        let s = match v {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return Err("bad int".into()),
        };
        if let Ok(u) = s.parse::<BigUint>() {
            return Ok(word_int(&u));
        }
        let neg = s.parse::<num_bigint::BigInt>().map_err(|e| e.to_string())?;
        let modulus = BigUint::from(1u8) << 256usize;
        let raw = ((neg + num_bigint::BigInt::from(modulus.clone())).to_biguint())
            .ok_or("int overflow")?;
        return Ok(word_int(&raw));
    }
    if t.starts_with("bytes") && t != "bytes" {
        let size: usize = t[5..].parse().map_err(|_| format!("bad type {t}"))?;
        let raw = match v {
            Value::String(s) => unhex(s)?,
            _ => return Err("bytes must be a hex string".into()),
        };
        if raw.len() > size {
            return Err(format!("bytes{size} got {}", raw.len()));
        }
        out[..raw.len()].copy_from_slice(&raw);
        return Ok(out);
    }
    Err(format!("cannot encode {t}"))
}

pub fn encode(types: &[String], values: &[Value]) -> Result<Vec<u8>, String> {
    let mut head = Vec::new();
    let mut tail = Vec::new();
    let mut offset = 32 * types.len();
    for (t, v) in types.iter().zip(values.iter()) {
        if !is_dynamic(t) {
            head.extend_from_slice(&enc_single(t, v)?);
            continue;
        }
        head.extend_from_slice(&word_int(&BigUint::from(offset)));
        let chunk: Vec<u8> = if t == "string" {
            let raw = v.as_str().ok_or("string required")?.as_bytes().to_vec();
            let mut c = word_int(&BigUint::from(raw.len())).to_vec();
            c.extend_from_slice(&raw);
            c.resize(c.len() + (32 - raw.len() % 32) % 32, 0);
            c
        } else if t == "bytes" {
            let raw = unhex(v.as_str().ok_or("bytes hex required")?)?;
            let mut c = word_int(&BigUint::from(raw.len())).to_vec();
            c.extend_from_slice(&raw);
            c.resize(c.len() + (32 - raw.len() % 32) % 32, 0);
            c
        } else {
            let inner = &t[..t.len() - 2];
            let items = v.as_array().ok_or("array required")?;
            let mut c = word_int(&BigUint::from(items.len())).to_vec();
            for item in items {
                c.extend_from_slice(&encode(&[inner.to_string()], std::slice::from_ref(item))?);
            }
            c
        };
        offset += chunk.len();
        tail.extend_from_slice(&chunk);
    }
    head.extend_from_slice(&tail);
    Ok(head)
}

pub fn calldata(sig: &str, values: &[Value]) -> Result<String, String> {
    let types = types_of(sig);
    if types.len() != values.len() {
        return Err(format!("{sig} takes {} args, got {}", types.len(), values.len()));
    }
    let mut out = unhex(&selector(sig))?;
    out.extend_from_slice(&encode(&types, values)?);
    Ok(format!("0x{}", hex(&out)))
}

fn take(data: &[u8], at: usize) -> Result<&[u8], String> {
    data.get(at..at + 32).ok_or_else(|| "short ABI data".to_string())
}

fn dec_single(t: &str, chunk: &[u8]) -> Result<Value, String> {
    if t == "address" {
        return Ok(Value::String(format!("0x{}", hex(&chunk[12..32]))));
    }
    if t == "bool" {
        return Ok(Value::Bool(chunk.iter().any(|b| *b != 0)));
    }
    if t.starts_with("uint") {
        // decimal string: u128 covers real balances, bigger stays exact
        let n = BigUint::from_bytes_be(chunk);
        return Ok(Value::String(n.to_string()));
    }
    if t.starts_with("int") {
        let n = num_bigint::BigInt::from_bytes_be(num_bigint::Sign::Plus, chunk);
        return Ok(Value::String(n.to_string()));
    }
    if t.starts_with("bytes") {
        let size: usize = t[5..].parse().unwrap_or(32);
        return Ok(Value::String(format!("0x{}", hex(&chunk[..size.min(32)]))));
    }
    Err(format!("cannot decode {t}"))
}

pub fn decode(types: &[String], data: &[u8]) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for (i, t) in types.iter().enumerate() {
        if !is_dynamic(t) {
            out.push(dec_single(t, take(data, i * 32)?)?);
            continue;
        }
        let ptr = BigUint::from_bytes_be(take(data, i * 32)?)
            .to_u64_digits()
            .first()
            .copied()
            .unwrap_or(0) as usize;
        if t == "string" || t == "bytes" {
            let len = BigUint::from_bytes_be(take(data, ptr)?)
                .to_u64_digits()
                .first()
                .copied()
                .unwrap_or(0) as usize;
            let body = data.get(ptr + 32..ptr + 32 + len).ok_or("short bytes")?;
            if t == "string" {
                out.push(Value::String(String::from_utf8_lossy(body).into_owned()));
            } else {
                out.push(Value::String(format!("0x{}", hex(body))));
            }
        } else {
            let inner = &t[..t.len() - 2];
            let count = BigUint::from_bytes_be(take(data, ptr)?)
                .to_u64_digits()
                .first()
                .copied()
                .unwrap_or(0) as usize;
            let mut items = Vec::new();
            for j in 0..count {
                let at = if is_dynamic(inner) {
                    let off = BigUint::from_bytes_be(take(data, ptr + 32 + j * 32)?)
                        .to_u64_digits()
                        .first()
                        .copied()
                        .unwrap_or(0) as usize;
                    ptr + 32 + off
                } else {
                    ptr + 32 + j * 32
                };
                if is_dynamic(inner) {
                    let len = BigUint::from_bytes_be(take(data, at)?)
                        .to_u64_digits()
                        .first()
                        .copied()
                        .unwrap_or(0) as usize;
                    let body = data.get(at + 32..at + 32 + len).ok_or("short string")?;
                    items.push(Value::String(String::from_utf8_lossy(body).into_owned()));
                } else {
                    items.push(dec_single(inner, take(data, at)?)?);
                }
            }
            out.push(Value::Array(items));
        }
    }
    Ok(out)
}

pub fn decode_types(spec: &str, data: &str) -> Result<Value, String> {
    let types: Vec<String> = spec
        .split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    let raw = unhex(data)?;
    let values = decode(&types, &raw)?;
    if values.len() == 1 {
        Ok(values.into_iter().next().unwrap())
    } else {
        Ok(Value::Array(values))
    }
}

pub fn one(t: &str, data: &str) -> Result<Value, String> {
    decode_types(t, data)
}

/// Decimal string -> f64 for display, without touching the exact value.
pub fn as_f64(v: &Value) -> f64 {
    match v {
        Value::String(s) => s.parse().unwrap_or(0.0),
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub fn fixed(v: &Value, decimals: u32) -> String {
    format!("{:.1$}", as_f64(v) / 10f64.powi(decimals as i32), decimals as usize)
}

pub fn short_addr(a: &str) -> String {
    if a.len() > 12 {
        format!("{}…{}", &a[..8], &a[a.len() - 4..])
    } else {
        a.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keccak_vectors() {
        assert_eq!(hex(&keccak(b"")), "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470");
        assert_eq!(hex(&keccak(b"abc")), "4e03657aea45a94fc7d47ba826c8d667c0d1e6e33a64a036ec44f58fa12d6c45");
    }

    #[test]
    fn selectors() {
        assert_eq!(selector("balanceOf(address)"), "70a08231");
        assert_eq!(selector("transfer(address,uint256)"), "a9059cbb");
        assert_eq!(selector("name()"), "06fdde03");
        assert_eq!(selector("NewOwner(bytes32,bytes32,address)"), "ce0457fe");
    }

    #[test]
    fn transfer_calldata_matches_vector() {
        let cd = calldata(
            "transfer(address,uint256)",
            &[json!("0x000000000000000000000000000000000000dEaD"), json!(1)],
        )
        .unwrap();
        assert_eq!(
            cd,
            "0xa9059cbb000000000000000000000000000000000000000000000000000000000000dead0000000000000000000000000000000000000000000000000000000000000001"
        );
    }

    #[test]
    fn roundtrip_string_and_array() {
        let enc = encode(
            &["string".into(), "uint256".into()],
            &[json!("hi"), json!(7)],
        )
        .unwrap();
        let dec = decode(&["string".into(), "uint256".into()], &enc.clone()).unwrap();
        assert_eq!(dec[0], json!("hi"));
        assert_eq!(dec[1], json!("7"));

        let enc = encode(&["address[]".into()], &[json!(["0x0000000000000000000000000000000000000001"])]).unwrap();
        let dec = decode(&["address[]".into()], &enc).unwrap();
        assert_eq!(dec[0][0], json!("0x0000000000000000000000000000000000000001"));
    }
}
