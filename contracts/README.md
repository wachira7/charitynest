# CharityNest contracts (Foundry)

Planned contracts (phase 1):

- `CharityRegistry.sol`: registers tenant organisations and stores anchored record
  hashes (e.g. a monthly Merkle root of an org's transactions), so anyone can
  verify that off-chain books were not altered afterwards.
- `CharityVault.sol`: optional per-org vault for crypto donations.

Postgres (the Rust backend) is the source of truth for all funds; the chain is
the audit layer.

## Setup

```bash
curl -L https://foundry.paradigm.xyz | bash   # installs foundryup
foundryup                                     # installs forge, cast, anvil, chisel
```

`lib/forge-std` is a git submodule. After a fresh clone, fetch it with
`git submodule update --init --recursive` (or clone with `--recurse-submodules`).

## Commands

```bash
forge build            # compile
forge test -vvv        # run tests (Solidity tests in test/)
forge fmt              # format
anvil                  # local chain on :8545
forge bind --bindings-path ../backend/bindings   # typed Rust bindings for the backend (later)
```
