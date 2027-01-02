# CharityNest contracts (Foundry)

- `CharityRegistry.sol` (built, not deployed yet): one fingerprint per organisation
  per month, so anyone can verify that off-chain books were not altered afterwards.
- `CharityVault.sol` (planned): optional per-org vault for crypto donations.

Postgres (the Rust backend) is the source of truth for all funds; the chain is
the audit layer.

## CharityRegistry

`anchor(orgId, period, root)` publishes a month's Merkle root. `verify(orgId, period,
recordHash, proof)` checks one transaction against it.

- **Permanent:** a published month can't be changed or removed, even by the owner.
- **Private:** no names, amounts or transaction counts on-chain. It never holds money.
- **Two roles:** the *publisher* (the backend's wallet) only publishes. The *owner*
  (a key kept offline) only replaces the publisher, or stops publishing by setting it
  to the zero address. Ownership is handed over in two steps and can't be renounced.
- **Limits:** it proves a record was in the published month, unchanged. It doesn't
  prove the record was true, or that nothing was left out.

Formats the Rust backend must match:

| Value | Format |
|---|---|
| `orgId` | the organisation's UUID as `bytes16` |
| `period` | `uint32` YYYYMM, e.g. `202612` |
| `recordHash` | `bytes32`, `keccak256(salt ++ text)`; the text is defined in `backend/src/anchoring/record.rs` |
| leaf | `keccak256(0x00 ++ recordHash)` |
| inner node | `keccak256(smaller ++ larger)`, the two children sorted (OpenZeppelin `MerkleProof`) |

## Setup

```bash
curl -L https://foundry.paradigm.xyz | bash   # installs foundryup
foundryup                                     # installs forge, cast, anvil, chisel
```

The libraries in `lib/` (forge-std, OpenZeppelin) are git submodules. After a fresh clone, fetch them with
`git submodule update --init --recursive` (or clone with `--recurse-submodules`).

## Commands

```bash
forge build            # compile
forge test -vvv        # run tests (Solidity tests in test/)
forge fmt              # format
anvil                  # local chain on :8545
forge bind --bindings-path ../backend/bindings   # typed Rust bindings for the backend (later)
```

## Local end-to-end test

`anvil` has ready-made accounts with fake ETH. Their keys are **public**: never use them
on a real network.

```bash
# Terminal 1: a local blockchain that remembers its state between runs
anvil --state anvil-state.json

# Terminal 2, in contracts/: deploy (accounts 2 and 1 are the owner and the publisher)
REGISTRY_OWNER=0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC \
REGISTRY_PUBLISHER=0x70997970C51812dc3A010C7d01b50e0d17dc79C8 \
forge script script/DeployCharityRegistry.s.sol --broadcast \
  --rpc-url http://127.0.0.1:8545 \
  --private-key 0xac0974bec39a17e36ba4a6b4d238ff944bacb478cbed5efcae784d7bf4f2ff80
```

It prints `CharityRegistry: 0x...`. Add to `backend/.env`:

```bash
CHAIN_RPC_URL=http://127.0.0.1:8545
REGISTRY_ADDRESS=0x...
PUBLISHER_PRIVATE_KEY=0x59c6995e998f97a5a0044966f0945389dc9e86dae88c7a8412f4603b6b78690d
```

Start the backend. It seals and publishes finished months straight away, then hourly.
Get a proof from `GET /orgs/{org_id}/transactions/{id}/proof`, and ask the contract:

```bash
cast call --rpc-url http://127.0.0.1:8545 <contract> \
  "verify(bytes16,uint32,bytes32,bytes32[])(bool)" \
  <org_id> <period> <record_hash> "[<proof>,<proof>]"
```
