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
  auth/           password hashing (argon2), sessions, AuthUser/OrgMember extractors
  validate.rs     request input validation
  openapi.rs      OpenAPI document (Swagger UI at /docs)
  routes/         one module per feature, each exposing router()
migrations/       SQL migrations, applied automatically at startup
tests/            integration tests (in-memory requests, no open port)
```

## Run locally

```bash
docker compose up -d postgres     # from the repo root
cp .env.example .env
cargo run                         # http://localhost:8080/docs  (Swagger UI)
```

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
cargo test --test auth            # register, login, logout, me
cargo test --test orgs            # organisations and members
cargo test --test tenancy         # Row-Level Security and privileges, straight in SQL
cargo test --lib                  # unit tests: roles, validation
cargo test --test auth login      # only tests in auth whose name contains "login"
```

A new module gets a new file `tests/<module>.rs` starting with `mod common;`.

## Multitenancy

Shared tables with a `tenant_id` column, isolated by PostgreSQL Row-Level Security.
Handlers that act inside an organisation use `db::begin_tenant_tx(pool, tenant_id, user_id)`:
the transaction switches to the `charitynest_app` role and sets the current tenant, so
Postgres hides every other organisation's rows. `tests/tenancy.rs` proves this.

Only sign-up, login, invitation acceptance and platform-admin operations use the
pool directly (no RLS).

New migration: `cargo install sqlx-cli --no-default-features --features rustls,postgres`
once, then `sqlx migrate add <name>`.
