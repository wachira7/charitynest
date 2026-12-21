//! Tenancy module (database level): Row-Level Security, column privileges and
//! membership rules, tested directly against Postgres.
//! Run alone with `cargo test --test tenancy`.
//!
//! `#[sqlx::test]` creates a fresh temporary database per test (using DATABASE_URL
//! from backend/.env), applies all migrations, and drops it afterwards.
//! Needs Postgres running: `docker compose up -d postgres`.

use charitynest_api::{db::begin_tenant_tx, roles::TenantRole};
use sqlx::PgPool;
use uuid::Uuid;

struct Seed {
    tenant_a: Uuid,
    tenant_b: Uuid,
    alice: Uuid, // admin of A
    bob: Uuid,   // admin of B
}

/// Two organisations, each with one admin. Runs in system context (no RLS).
async fn seed(pool: &PgPool) -> Seed {
    let tenant_a = insert_tenant(pool, "St. Mark Parish", "st-mark").await;
    let tenant_b = insert_tenant(pool, "Clean Water NGO", "clean-water").await;
    let alice = insert_user(pool, "alice@example.org").await;
    let bob = insert_user(pool, "bob@example.org").await;
    add_member(pool, tenant_a, alice, TenantRole::Admin).await;
    add_member(pool, tenant_b, bob, TenantRole::Admin).await;
    Seed {
        tenant_a,
        tenant_b,
        alice,
        bob,
    }
}

async fn insert_tenant(pool: &PgPool, name: &str, slug: &str) -> Uuid {
    sqlx::query_scalar("INSERT INTO tenants (name, slug, kind) VALUES ($1, $2, 'ngo') RETURNING id")
        .bind(name)
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn insert_user(pool: &PgPool, email: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (email, name, password_hash) VALUES ($1, $1, 'x') RETURNING id",
    )
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn add_member(pool: &PgPool, tenant: Uuid, user: Uuid, role: TenantRole) {
    sqlx::query("INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(tenant)
        .bind(user)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
}

/// The Postgres error code and constraint name of a failed query.
fn db_error(err: sqlx::Error) -> (String, Option<String>) {
    let db = err.as_database_error().expect("expected a database error");
    (
        db.code().unwrap_or_default().to_string(),
        db.constraint().map(str::to_string),
    )
}

#[sqlx::test]
async fn tenant_sees_only_its_own_rows(pool: PgPool) {
    let s = seed(&pool).await;
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();

    let tenants: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM tenants")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(tenants, vec![s.tenant_a]);

    let member_tenants: Vec<Uuid> = sqlx::query_scalar("SELECT tenant_id FROM memberships")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(member_tenants, vec![s.tenant_a]);

    // Bob belongs only to B, so he is invisible from A.
    let users: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM users")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    assert_eq!(users, vec![s.alice]);
}

#[sqlx::test]
async fn tenant_cannot_change_another_tenants_rows(pool: PgPool) {
    let s = seed(&pool).await;
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();

    // Updating B's row from A matches nothing: the row is invisible.
    let updated = sqlx::query("UPDATE tenants SET name = 'hijacked' WHERE id = $1")
        .bind(s.tenant_b)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(updated.rows_affected(), 0);

    // Inserting a row that belongs to B is rejected outright.
    let err =
        sqlx::query("INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, 'member')")
            .bind(s.tenant_b)
            .bind(s.alice)
            .execute(&mut *tx)
            .await
            .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected an RLS violation");
}

#[sqlx::test]
async fn no_tenant_context_sees_nothing(pool: PgPool) {
    seed(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL ROLE charitynest_app")
        .execute(&mut *tx)
        .await
        .unwrap();

    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM tenants")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test]
async fn tenant_context_does_not_outlive_its_transaction(pool: PgPool) {
    let s = seed(&pool).await;
    let mut conn = pool.acquire().await.unwrap();

    sqlx::query("BEGIN").execute(&mut *conn).await.unwrap();
    sqlx::query("SET LOCAL ROLE charitynest_app")
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("SELECT set_config('app.tenant_id', $1, true)")
        .bind(s.tenant_a.to_string())
        .execute(&mut *conn)
        .await
        .unwrap();
    sqlx::query("COMMIT").execute(&mut *conn).await.unwrap();

    // Same connection, next "request": the tenant and role are gone.
    let (tenant, role): (Option<Uuid>, String) =
        sqlx::query_as("SELECT app_current_tenant(), current_user::text")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    assert_eq!(tenant, None);
    assert_ne!(role, "charitynest_app");
}

#[sqlx::test]
async fn last_admin_cannot_be_removed_or_demoted(pool: PgPool) {
    let s = seed(&pool).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("DELETE FROM memberships WHERE user_id = $1")
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).1.as_deref(), Some("tenant_has_admin"));
    drop(tx); // rolls back

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("UPDATE memberships SET role = 'member' WHERE user_id = $1")
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).1.as_deref(), Some("tenant_has_admin"));
}

#[sqlx::test]
async fn admin_can_step_down_once_another_admin_exists(pool: PgPool) {
    let s = seed(&pool).await;
    let carol = insert_user(&pool, "carol@example.org").await;
    add_member(&pool, s.tenant_a, carol, TenantRole::Admin).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    sqlx::query("UPDATE memberships SET role = 'treasurer' WHERE user_id = $1")
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test]
async fn deleting_a_tenant_removes_its_memberships(pool: PgPool) {
    let s = seed(&pool).await;

    // System context (e.g. a platform admin closing an organisation).
    sqlx::query("DELETE FROM tenants WHERE id = $1")
        .bind(s.tenant_a)
        .execute(&pool)
        .await
        .unwrap();

    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM memberships WHERE tenant_id = $1")
            .bind(s.tenant_a)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
    // Bob's organisation is untouched.
    let bob_memberships: i64 =
        sqlx::query_scalar("SELECT count(*) FROM memberships WHERE user_id = $1")
            .bind(s.bob)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(bob_memberships, 1);
}

#[sqlx::test]
async fn tenant_code_cannot_read_password_hashes_or_sessions(pool: PgPool) {
    let s = seed(&pool).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("SELECT password_hash FROM users")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
    drop(tx);

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("SELECT * FROM sessions")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
}

#[sqlx::test]
async fn users_cannot_promote_themselves_to_platform_roles(pool: PgPool) {
    let s = seed(&pool).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("UPDATE users SET platform_role = 'super_admin' WHERE id = $1")
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
    drop(tx);

    // Changing your own name is still allowed.
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let updated = sqlx::query("UPDATE users SET name = 'Alice W.' WHERE id = $1")
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(updated.rows_affected(), 1);
}

#[sqlx::test]
async fn orgs_cannot_unsuspend_or_delete_themselves(pool: PgPool) {
    let s = seed(&pool).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("UPDATE tenants SET suspended_at = NULL WHERE id = $1")
        .bind(s.tenant_a)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
    drop(tx);

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("DELETE FROM tenants WHERE id = $1")
        .bind(s.tenant_a)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
}

#[sqlx::test]
async fn memberships_only_change_role_and_invitations_never_change(pool: PgPool) {
    let s = seed(&pool).await;

    // Moving Alice's admin membership over to Bob (or to another organisation) is refused.
    for sql in [
        "UPDATE memberships SET user_id = $1",
        "UPDATE memberships SET tenant_id = $1",
    ] {
        let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
        let target = if sql.contains("user_id") {
            s.bob
        } else {
            s.tenant_b
        };
        let err = sqlx::query(sql)
            .bind(target)
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            db_error(err).0,
            "42501",
            "{sql}: expected permission denied"
        );
    }

    // Invitations can't be edited in tenant context (accepting runs in system context).
    sqlx::query(
        "INSERT INTO invitations (tenant_id, email, role, token_hash, expires_at)
         VALUES ($1, 'carol@example.org', 'member', '\\x01', now() + interval '1 day')",
    )
    .bind(s.tenant_a)
    .execute(&pool)
    .await
    .unwrap();
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("UPDATE invitations SET role = 'admin'")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
}

#[sqlx::test]
async fn audit_log_is_append_only_and_private(pool: PgPool) {
    let s = seed(&pool).await;
    let insert = "INSERT INTO audit_log (tenant_id, actor_id, action) VALUES ($1, $2, 'test')";

    // The app can add entries for its own organisation, and read them.
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    sqlx::query(insert)
        .bind(s.tenant_a)
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 1);
    tx.commit().await.unwrap();

    // ...but never change or delete them, or write into another organisation's log.
    for sql in [
        "UPDATE audit_log SET action = 'forged'",
        "DELETE FROM audit_log",
    ] {
        let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
        let err = sqlx::query(sql).execute(&mut *tx).await.unwrap_err();
        assert_eq!(
            db_error(err).0,
            "42501",
            "{sql}: expected permission denied"
        );
    }
    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query(insert)
        .bind(s.tenant_b)
        .bind(s.alice)
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "row-level security");
    drop(tx);

    // Organisation B can't see A's entry.
    let mut tx = begin_tenant_tx(&pool, s.tenant_b, s.bob).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 0);
    drop(tx);

    // Even system context (the table owner) can't rewrite an entry.
    let err = sqlx::query("UPDATE audit_log SET action = 'forged'")
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501");
}

#[sqlx::test]
async fn currency_is_fixed_but_threshold_can_change(pool: PgPool) {
    let s = seed(&pool).await;

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let err = sqlx::query("UPDATE tenants SET currency = 'USD'")
        .execute(&mut *tx)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501", "expected permission denied");
    drop(tx);

    let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
    let updated = sqlx::query("UPDATE tenants SET approval_threshold = 0")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(updated.rows_affected(), 1, "only its own organisation");
}

#[sqlx::test]
async fn funders_cannot_be_deleted_or_moved(pool: PgPool) {
    let s = seed(&pool).await;
    // Seeded organisations got their "Own funds" funder from the trigger.
    let own_funds: Uuid =
        sqlx::query_scalar("SELECT id FROM funders WHERE tenant_id = $1 AND kind = 'internal'")
            .bind(s.tenant_a)
            .fetch_one(&pool)
            .await
            .unwrap();

    for (sql, bind_b) in [
        ("DELETE FROM funders WHERE id = $1", false),
        ("UPDATE funders SET tenant_id = $2 WHERE id = $1", true),
    ] {
        let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
        let mut query = sqlx::query(sql).bind(own_funds);
        if bind_b {
            query = query.bind(s.tenant_b);
        }
        let err = query.execute(&mut *tx).await.unwrap_err();
        assert_eq!(
            db_error(err).0,
            "42501",
            "{sql}: expected permission denied"
        );
    }
}

/// Inserts a transaction straight into the database (system context).
async fn insert_transaction(
    pool: &PgPool,
    tenant: Uuid,
    recorder: Uuid,
    funder: Option<Uuid>,
    needs_approval: bool,
    status: &str,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO transactions (tenant_id, direction, amount, currency, occurred_on, funder_id,
                                   method, description, needs_approval, status, recorded_by)
         VALUES ($1, 'income', 100, 'KES', '2026-12-20', $2, 'cash', 'test', $3,
                 $4::transaction_status, $5)
         RETURNING id",
    )
    .bind(tenant)
    .bind(funder)
    .bind(needs_approval)
    .bind(status)
    .bind(recorder)
    .fetch_one(pool)
    .await
}

#[sqlx::test]
async fn approved_transactions_never_change(pool: PgPool) {
    let s = seed(&pool).await;
    let id = insert_transaction(&pool, s.tenant_a, s.alice, None, false, "approved")
        .await
        .unwrap();

    // Not through the app role...
    for sql in [
        "UPDATE transactions SET status = 'withdrawn' WHERE id = $1",
        "UPDATE transactions SET amount = 1 WHERE id = $1",
        "DELETE FROM transactions WHERE id = $1",
    ] {
        let mut tx = begin_tenant_tx(&pool, s.tenant_a, s.alice).await.unwrap();
        let err = sqlx::query(sql)
            .bind(id)
            .execute(&mut *tx)
            .await
            .unwrap_err();
        assert_eq!(
            db_error(err).0,
            "42501",
            "{sql}: expected permission denied"
        );
    }
    // ...and not even by the table owner.
    let err = sqlx::query("UPDATE transactions SET review_note = 'edited' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(db_error(err).0, "42501");
}

#[sqlx::test]
async fn nobody_approves_their_own_transaction(pool: PgPool) {
    let s = seed(&pool).await;
    let id = insert_transaction(&pool, s.tenant_a, s.alice, None, true, "pending")
        .await
        .unwrap();

    let err = sqlx::query(
        "UPDATE transactions SET status = 'approved', reviewed_by = $2, reviewed_at = now()
         WHERE id = $1",
    )
    .bind(id)
    .bind(s.alice)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(db_error(err), ("23514".into(), Some("four_eyes".into())));

    // Approving without saying who is refused too.
    let err = sqlx::query("UPDATE transactions SET status = 'approved' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap_err();
    assert_eq!(
        db_error(err),
        ("23514".into(), Some("decisions_are_signed".into()))
    );

    // A transaction that needs approval can't start out approved.
    let err = insert_transaction(&pool, s.tenant_a, s.alice, None, false, "pending")
        .await
        .unwrap_err();
    assert_eq!(
        db_error(err).1.as_deref(),
        Some("approved_unless_approval_needed")
    );
}

#[sqlx::test]
async fn transactions_cannot_point_at_another_organisations_funder(pool: PgPool) {
    let s = seed(&pool).await;
    let their_funder: Uuid = sqlx::query_scalar("SELECT id FROM funders WHERE tenant_id = $1")
        .bind(s.tenant_b)
        .fetch_one(&pool)
        .await
        .unwrap();

    // Even in system context, where Row-Level Security doesn't apply: the composite
    // foreign key (tenant_id, funder_id) is what refuses it.
    let err = insert_transaction(
        &pool,
        s.tenant_a,
        s.alice,
        Some(their_funder),
        false,
        "approved",
    )
    .await
    .unwrap_err();
    assert_eq!(db_error(err).0, "23503", "expected foreign-key violation");
}
