# evm-mcp (Rust)

Read-only EVM data as primitives, for an agent to compose. Ethereum, Gnosis
Chain, Base. No API keys, no signer, no write path.

Rust port of the Python server; same tool surface, same constants, same
verified behaviour.

```
tools
  ens_resolve            name -> address (+ reverse confirmation)
  ens_reverse            address -> primary name
  ens_subdomains         child names of a name, with resolved addresses
  native_balance         one address, one chain
  token_balances         one address, one chain
  nft_holdings           one address, one chain
  tx_history             one address, one chain
  contract_read          any view function, any contract
  erc20_info             symbol/name/decimals/supply (+ one holder)
  frankencoin_balances   ZCHF, FPS, svZCHF, savings in both modules
  frankencoin_positions  open minting positions owned by a wallet
  gnosis_pay             Safe + Delay/Roles modules + real controller
```

Primitives on purpose: no tool walks ENS, resolves subdomains and merges
balances for you. Each call returns its own intermediate result so the caller
can re-check it, narrow it, or reuse it in a different direction.

## Sources

| question | transport |
|---|---|
| token balances (eth, gnosis) | Blockscout v2 index |
| token balances (base) | CoinGecko public token list + Multicall3 |
| NFT holdings | Blockscout v2 (eth, gnosis only) |
| tx history | Blockscout v2 (eth, gnosis only) |
| contract / DeFi state | `eth_call` on public RPC |
| ENS | registry + resolver on L1; subdomains from `NewOwner` logs |
| Gnosis Pay | account factory logs, else the wallet's module call history |

Base has no keyless indexer: `base.blockscout.com` sits behind a Cloudflare
challenge and Blockscout's Base API is a paid product. Base therefore gives
native balance, ERC-20 balances via list + Multicall3, and any contract read —
but no NFT listing or tx history.

## Build and run

```bash
cargo build --release
./target/release/evm-mcp        # MCP on stdin/stdout
cargo test                      # 6 unit tests: keccak, selectors, ABI, namehash
```

Register with an agent:

```yaml
mcp_servers:
  evm:
    command: "/path/to/evm-mcp-rs/target/release/evm-mcp"
    timeout: 120
```

## Notes worth keeping

- **keccak, not sha3.** `sha3` crate's `Keccak256`, because `Sha3_256` is a
  different function and silently wrong for selectors and namehash.
- **Big integers are decimal strings.** ERC-20 balances routinely exceed u128;
  ABI words decode through `num-bigint` and print as strings, never floats.
- **Multicall3 tuple framing is hand-written.** `aggregate3((address,bool,bytes)[])`
  is not expressible in the general ABI encoder here, and it is what makes a
  2964-token scan cost ~10 requests instead of 2964.
- **Frankencoin price scale is `36 - collateralDecimals`.** A `/1e18` guess
  misreports USDC-collateralised positions by 12 orders of magnitude.
- **Positions are discovered from `PositionOpened` on both hub versions** and
  re-read on-chain, because ownership is transferable and the hub has no index.
- **Gnosis Pay accounts are not in the Safe owner index.** Their `owners` array
  is the `0x…02` sentinel; the controller is a member of the account's Delay
  module. Falling back to scanning the wallet's recent call targets is what
  finds accounts created outside the current factories.

## Limits

- Read-only, mainnet only.
- Public endpoints rate-limit; requests are paced process-wide.
- `token_balances` on Base is list-bounded; unlisted tokens are invisible.
- `tx_history` / `nft_holdings` fail explicitly on Base instead of returning [].
- ENS subdomain labels come from the NameWrapper; an unwrapped child yields its
  node hash instead of a readable name.
