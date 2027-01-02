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
| `recordHash` | `bytes32`, a salted hash of one transaction (fields defined with the backend) |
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
