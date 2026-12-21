//! Database access helpers, chiefly the tenant-scoped transaction.
//!
//! Two ways to reach the database:
//! - **Tenant context**, [`begin_tenant_tx`]: everything a member does inside their
//!   organisation. Row-Level Security limits every query to that organisation.
//! - **System context**, the pool directly: sign-up, login, accepting an invitation,
//!   platform-admin operations. RLS does not apply, so keep this code small and
//!   deliberate.

use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// A transaction in which Postgres only shows rows of `tenant_id`, acting as `user_id`.
///
/// `SET LOCAL` and `set_config(.., true)` last only until the transaction ends, so a
/// pooled connection never carries one request's tenant into the next request.
/// Dropping the transaction without `commit()` rolls it back.
pub async fn begin_tenant_tx(
    pool: &PgPool,
    tenant_id: Uuid,
    user_id: Uuid,
) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;

    // Drop the login user's privileges for this transaction; RLS applies to this role.
    sqlx::query("SET LOCAL ROLE charitynest_app")
        .execute(&mut *tx)
        .await?;

    sqlx::query(
        "SELECT set_config('app.tenant_id', $1, true), set_config('app.user_id', $2, true)",
    )
    .bind(tenant_id.to_string())
    .bind(user_id.to_string())
    .execute(&mut *tx)
    .await?;

    Ok(tx)
}
