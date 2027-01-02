# CharityNest API (Rust)

Axum + Tokio + SQLx on PostgreSQL.

## Layout

```
src/
  main.rs         boot: config, logging, DB pool, migrations, serve
  lib.rs          app(): routes + middleware (shared with tests)
  config.rs       env config
  error.rs        AppError -> JSON error responses
  state.rs        AppState (DB pool) shared by handlers
  db.rs           begin_tenant_tx(): tenant-scoped transaction (Row-Level Security)
  roles.rs        PlatformRole, TenantRole and what each role may do
  auth/           passwords (argon2 + breach check), sessions, client IP, extractors
  email.rs        outgoing email (SMTP / log / in-memory for tests)
  rate_limit.rs   Postgres-backed rate limits (login, sign-up, password reset)
  maintenance.rs  hourly clean-up of expired sessions, reset links, rate-limit rows
  validate.rs     request input validation
  openapi.rs      OpenAPI document (Swagger UI at /docs)
  routes/         one module per feature, each exposing router()
migrations/       SQL migrations, applied automatically at startup
tests/            integration tests (in-memory requests, no open port)
```

## Run locally

```bash
docker compose up -d postgres mailpit   # from the repo root
cp .env.example .env
cargo run                               # http://localhost:8080/docs  (Swagger UI)
```

Emails the API sends (password reset, invitations) land in Mailpit's inbox at
http://localhost:8025. Nothing is delivered to real addresses.

In Swagger UI: call `POST /auth/register` or `POST /auth/login`, copy the `token`,
click **Authorize**, paste it, and the protected endpoints work. The same spec is at
`/openapi.json`; Bruno and Postman can import it as a collection.

## Checks

```bash
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test                        # everything; needs Postgres (docker compose up -d postgres)
```

### Testing one module

Integration tests live in `tests/`, one file per module, with shared helpers in
`tests/common/mod.rs`:

```bash
cargo test --test health          # GET /health, /health/ready     (no DB needed)
cargo test --test docs            # /openapi.json, Swagger UI      (no DB needed)
cargo test --test auth            # register, login, logout, me, rate limits, breach check
cargo test --test password_reset  # forgot / reset password
cargo test --test maintenance     # clean-up of expired rows
cargo test --test orgs            # create and view organisations
cargo test --test members         # list members, change roles, remove, leave
cargo test --test settings        # currency, rename, approval threshold
cargo test --test audit_log       # what's recorded, who can read it, paging
cargo test --test funders         # add, edit, archive funders
cargo test --test transactions    # record, approve, reverse, crypto, summary, overspending
cargo test --test notifications   # emails to approvers and recorders
cargo test --test platform        # stats, suspensions, staff, make-super-admin
cargo test --test anchoring       # sealing months, proofs, tampering
cargo test --test anchoring_chain # publishing to a local blockchain (needs Foundry)
cargo test --test invitations     # invite, list, cancel, preview, accept
cargo test --test tenancy         # Row-Level Security and privileges, straight in SQL
cargo test --lib                  # unit tests: roles, validation
cargo test --test auth login      # only tests in auth whose name contains "login"
```

A new module gets a new file `tests/<module>.rs` starting with `mod common;`.

## Passwords and login protection

- **Password rule:** 10 to 128 characters, anything allowed, no complexity rules
  (NIST SP 800-63B). Passwords found in known data breaches are rejected, checked
  with the Have I Been Pwned range API (only 5 characters of the SHA-1 hash leave
  the server). If that API is down, the check is skipped and a warning is logged.
- **Rate limits** (429 with a `Retry-After` header):

  | What | Limit |
  |---|---|
  | Failed logins, per account + IP | 5 per 15 min |
  | Failed logins, per IP | 50 per 15 min |
  | Sign-ups, per IP | 20 per hour |
  | Password-reset requests, per email / per IP | 3 / 20 per hour |
  | Invitations sent, per organisation | 50 per hour |

  Locked yourself out while testing? `docker compose exec postgres psql -U charitynest
  -d charitynest -c "DELETE FROM rate_limit_events"`.
- **Password reset:** `POST /auth/password/forgot` emails a one-time link (valid 1 hour);
  `POST /auth/password/reset` sets the new password and logs out every session.

## Invitations

1. An admin calls `POST /orgs/{org_id}/invitations` with an email and a role. A link,
   valid 7 days, is emailed (`{APP_URL}/accept-invite?token=...`). Inviting the same
   address again replaces the old link.
2. `POST /invitations/preview` with the token shows the organisation, role and invited
   address, without logging in.
3. The invitee logs in or registers **with the invited address** and calls
   `POST /invitations/accept`. Another account gets 403, so a forwarded email is useless.

Admins can list pending invitations (`GET`) and cancel one (`DELETE .../{invitation_id}`).
To try it in Swagger: invite an address, open the email in Mailpit, copy the token from
the link, register as that address, Authorize with the new token, and accept.

## Members

`GET /orgs/{org_id}/members` lists members (anyone in the organisation).
`PATCH /orgs/{org_id}/members/{user_id}` with `{"role": "treasurer"}` changes a role, and
`DELETE` on the same path removes a member; both are for admins. Any member can `DELETE`
their own id to leave. An organisation always keeps at least one admin: demoting or
removing the last one returns 409, so make someone else admin first.

## Organisation settings

- **Currency:** chosen at registration (`"currency": "UGX"`, default `KES`; list at
  `GET /currencies`) and fixed afterwards. Amounts are always whole numbers of the
  smallest unit: KES 50,000.00 is `5000000`. Donations in other currencies, crypto
  included, will keep their original amount on the transaction.
- **Name and kind:** `PATCH /orgs/{org_id}` (admins).
- **Approval threshold:** `PUT /orgs/{org_id}/approval-threshold` (admins) with
  `{"threshold": 5000000}`; `0` means every transaction needs a second person,
  `null` turns approval off (the default). Turning it on needs at least two admins
  or treasurers, since nobody approves their own transactions.

## Funders

Who the money comes from: `individual`, `organisation` (foundation, NGO, company,
church body), `government`, or `internal` (the organisation's own money: offerings,
dues, fundraising). Every organisation starts with an internal **Own funds** funder.
`/orgs/{org_id}/funders`: admins and treasurers add and edit (`PATCH`, where `null`
clears email, phone or notes); secretaries can view. Funders are archived
(`{"archived": true}`), never deleted, because transactions refer to them.

## Transactions

`POST /orgs/{org_id}/transactions` (admins and treasurers) records income or an
expense: `amount` in the smallest unit of the organisation's currency, the date, an
optional funder, a payment method and a description. Money sent in another
currency or as crypto also keeps `original_amount` (a string, exact to 18 decimal
places, e.g. `"0.25"` ETH) and `original_currency`.

- Above the approval threshold a transaction is `pending` until another admin or
  treasurer calls `.../approve` or `.../reject` (with a reason). The recorder or an
  admin can `.../withdraw` it. Otherwise it's `approved` at once.
- Approved transactions never change, not even for the table owner. Fix a mistake
  with `.../reverse`: a new entry that cancels the original in every total.
- `GET /orgs/{org_id}/summary?from=&to=` gives approved income, expenses, balance,
  pending totals and per-funder totals. Secretaries can read all of this.
- **No overspending.** An expense can't be more than its funder has left (409 with
  the amount available). Money with no funder is its own pot, and so is Own funds:
  record income into them before spending from them. Pending expenses hold their
  money until decided, and approving checks again. Reversals are always allowed.
  Each funder shows its `available` amount.

**Emails.** When a transaction goes `pending`, every other admin and treasurer gets
an email with its details and a link to decide. When it's approved or rejected,
whoever recorded it is told (with the reason, if rejected). Emails are sent after
the change is saved, in the background, so a mail problem never fails a request.
Locally they arrive in Mailpit (http://localhost:8025).

The database enforces the rules itself (see `tests/tenancy.rs`): nobody approves
their own transaction (`four_eyes`), decisions record who made them, and a
transaction can't point at another organisation's funder (composite foreign key).

## Audit log

Every change above, plus invitations and member changes, adds an entry to
`audit_log` in the same transaction as the change. `GET /orgs/{org_id}/audit-log`
(admins and treasurers) returns them newest first, 50 per page; pass the last `id` as
`?before=` for the next page. The app role can only insert and read entries, and a
trigger stops even the table owner from editing one.

## Anchoring: proof that the books weren't changed

Every hour a background task (`src/anchoring/`):

1. **Seals** each finished month. Every transaction approved in it is hashed with a
   random salt, and the hashes are combined into one fingerprint (a Merkle root).
   A transaction belongs to the month it was *approved* in, Nairobi time, so a
   finished month never gains entries. Sealing waits an hour after midnight.
2. **Publishes** new fingerprints to the `CharityRegistry` contract, if
   `CHAIN_RPC_URL`, `REGISTRY_ADDRESS` and `PUBLISHER_PRIVATE_KEY` are set. Without
   them months are still sealed, and are published once they're set.

Admins, treasurers and secretaries can read `GET /orgs/{org_id}/anchors` (sealed
months) and `GET /orgs/{org_id}/transactions/{id}/proof`. A proof holds the exact text
that was hashed, its salt and the sibling hashes. Anyone given it can call the
contract's `verify`, without an account here. It reveals nothing about other
transactions, except roughly how many there were that month.

To try it on a local blockchain, see "Local end-to-end test" in `contracts/README.md`.

## Platform administration

CharityNest's own staff work under `/platform/...`. They see **counts, never money**
(how many organisations, members and transactions, but no amounts, donors or
descriptions).

- **Super admin** (the owner). Make one from the command line, after registering
  the account. There's no way to do it over HTTP:
  ```bash
  cargo run -- make-super-admin you@example.org
  ```
  Then log in again in Swagger. `GET /auth/me` shows `"platform_role": "super_admin"`.
- **Platform admins** are added and removed by the super admin
  (`POST /platform/staff` with an existing account's email,
  `DELETE /platform/staff/{user_id}`). Removal takes effect on their next request.
- **Both** can see `GET /platform/stats`, list and search organisations
  (`GET /platform/orgs?q=&status=active|suspended`), open one (admins' contacts,
  activity), and **suspend** (with a reason) or **restore** it. Suspension emails
  the organisation's admins, and its members get a 403 that gives the reason. Nothing
  is deleted. Both events also appear in the organisation's own audit log.
- `GET /platform/audit-log` lists suspensions, restores and staff changes.

## Multitenancy

Shared tables with a `tenant_id` column, isolated by PostgreSQL Row-Level Security.
Handlers that act inside an organisation use `db::begin_tenant_tx(pool, tenant_id, user_id)`:
the transaction switches to the `charitynest_app` role and sets the current tenant, so
Postgres hides every other organisation's rows. `tests/tenancy.rs` proves this.

Only sign-up, login, password reset, invitation preview/acceptance and platform-admin
operations use the pool directly (no RLS), because they run before a tenant is known.

New migration: `cargo install sqlx-cli --no-default-features --features rustls,postgres`
once, then `sqlx migrate add <name>`.
