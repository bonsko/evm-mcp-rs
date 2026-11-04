mod abi;
mod chains;
mod data;
mod domain;
mod ens;

use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

const PROTOCOL: &str = "2024-11-05";

fn tool_list() -> Value {
    let chain_enum = json!(["ethereum", "gnosis", "base"]);
    json!([
        {"name": "ens_resolve", "description": "Resolve an ENS name to an address on Ethereum, with reverse confirmation.",
         "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}},
        {"name": "ens_reverse", "description": "Primary ENS name for an address (reverse record), if set.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}}, "required": ["address"]}},
        {"name": "ens_subdomains", "description": "Every subdomain recorded for an ENS name, with its resolved address.",
         "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}},
        {"name": "native_balance", "description": "Native coin balance for one address on one chain.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}, "chain": {"type": "string", "enum": chain_enum}}, "required": ["address"]}},
        {"name": "token_balances", "description": "ERC-20 balances for one address on one chain, non-zero only.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}, "chain": {"type": "string", "enum": chain_enum}}, "required": ["address"]}},
        {"name": "nft_holdings", "description": "ERC-721/1155 holdings for one address on one chain.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}, "chain": {"type": "string", "enum": chain_enum}, "limit": {"type": "integer"}}, "required": ["address"]}},
        {"name": "tx_history", "description": "Recent transactions for one address on one chain.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}, "chain": {"type": "string", "enum": chain_enum}, "limit": {"type": "integer"}}, "required": ["address"]}},
        {"name": "contract_read", "description": "Read-only eth_call: any contract, any view function.",
         "inputSchema": {"type": "object", "properties": {"chain": {"type": "string", "enum": chain_enum}, "to": {"type": "string"}, "signature": {"type": "string"}, "args": {"type": "array"}, "returns": {"type": "string"}}, "required": ["to", "signature"]}},
        {"name": "erc20_info", "description": "Symbol, name, decimals, supply for an ERC-20, optionally one holder's balance.",
         "inputSchema": {"type": "object", "properties": {"chain": {"type": "string", "enum": chain_enum}, "token": {"type": "string"}, "holder": {"type": "string"}}, "required": ["token"]}},
        {"name": "frankencoin_balances", "description": "Frankencoin balances on Ethereum: ZCHF, FPS, svZCHF, and deposits in both savings modules.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}}, "required": ["address"]}},
        {"name": "frankencoin_positions", "description": "Open Frankencoin minting positions owned by a wallet, read on-chain.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["address"]}},
        {"name": "gnosis_pay", "description": "Gnosis Pay account (Safe) for an owner on Gnosis Chain, with its Delay/Roles modules and the module member that controls it.",
         "inputSchema": {"type": "object", "properties": {"address": {"type": "string"}}, "required": ["address"]}},
    ])
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    args.get(key).filter(|v| !v.is_null())
}

fn string_arg(args: &Value, key: &str) -> Result<String, String> {
    arg(args, key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("{key} is required"))
}

fn chain_arg(args: &Value) -> String {
    arg(args, "chain")
        .and_then(|v| v.as_str())
        .unwrap_or("ethereum")
        .to_string()
}

pub fn call_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "ens_resolve" => ens::resolve(&string_arg(args, "name")?),
        "ens_reverse" => ens::reverse(&string_arg(args, "address")?),
        "ens_subdomains" => Ok(Value::Array(ens::subdomains(&string_arg(args, "name")?)?)),
        "native_balance" => data::native_balance(&chain_arg(args), &string_arg(args, "address")?),
        "token_balances" => data::token_balances(&chain_arg(args), &string_arg(args, "address")?),
        "nft_holdings" => data::nft_holdings(
            &chain_arg(args),
            &string_arg(args, "address")?,
            arg(args, "limit").and_then(|v| v.as_u64()).unwrap_or(50) as usize,
        ),
        "tx_history" => data::tx_history(
            &chain_arg(args),
            &string_arg(args, "address")?,
            arg(args, "limit").and_then(|v| v.as_u64()).unwrap_or(25) as usize,
        ),
        "contract_read" => {
            let cargs = arg(args, "args").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            data::contract_read(
                &chain_arg(args),
                &string_arg(args, "to")?,
                &string_arg(args, "signature")?,
                &cargs,
                arg(args, "returns").and_then(|v| v.as_str()),
            )
        }
        "erc20_info" => data::erc20_info(
            &chain_arg(args),
            &string_arg(args, "token")?,
            arg(args, "holder").and_then(|v| v.as_str()),
        ),
        "frankencoin_balances" => domain::balances(&string_arg(args, "address")?),
        "frankencoin_positions" => domain::positions(
            &string_arg(args, "address")?,
            arg(args, "limit").and_then(|v| v.as_u64()).unwrap_or(25) as usize,
        ),
        "gnosis_pay" => domain::gnosis_pay_lookup(&string_arg(args, "address")?),
        other => Err(format!("unknown tool {other}")),
    }
}

fn send(msg: Value) {
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    let _ = writeln!(lock, "{}", msg);
    let _ = lock.flush();
}

fn main() {
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = msg.get("id").cloned();
        if method == "notifications/initialized" || method == "initialized" || id.is_none() {
            continue;
        }
        let id = id.unwrap();
        match method {
            "initialize" => send(json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": PROTOCOL,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "evm-mcp", "version": "1.0.0"}
                }
            })),
            "tools/list" => send(json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tool_list()}})),
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match call_tool(name, &args) {
                    Ok(value) => send(json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {"content": [{"type": "text", "text": value.to_string()}]}
                    })),
                    Err(e) => send(json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {"content": [{"type": "text", "text": format!("error: {e}")}], "isError": true}
                    })),
                }
            }
            "ping" => send(json!({"jsonrpc": "2.0", "id": id, "result": {}})),
            other => send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("unknown method {other}")}})),
        }
    }
}
