//! Maintenance module: hourly deletion of expired rows.
//! Run alone with `cargo test --test maintenance`. Needs Postgres.

use charitynest_api::maintenance::delete_expired;
use sqlx::PgPool;

#[sqlx::test]
async fn deletes_only_expired_rows(pool: PgPool) {
    let user: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO users (email, name, password_hash) VALUES ('a@example.org', 'A', 'x') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES
            ('\\x01', $1, now() - interval '1 hour'),  -- expired
            ('\\x02', $1, now() + interval '1 day')    -- still valid",
    )
    .bind(user)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO rate_limit_events (kind, subject, created_at) VALUES
            ('test', 'old', now() - interval '2 days'),
            ('test', 'new', now())",
    )
    .execute(&pool)
    .await
    .unwrap();

    let tenant: uuid::Uuid = sqlx::query_scalar(
        "INSERT INTO tenants (name, slug, kind) VALUES ('T', 'tenant', 'other') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO invitations (tenant_id, email, role, token_hash, expires_at, accepted_at) VALUES
            ($1, 'old@x.org',      'member', '\\x11', now() - interval '31 days', NULL),   -- long expired
            ($1, 'recent@x.org',   'member', '\\x12', now() - interval '1 day',   NULL),   -- recently expired
            ($1, 'accepted@x.org', 'member', '\\x13', now() - interval '60 days', now())   -- kept as history",
    )
    .bind(tenant)
    .execute(&pool)
    .await
    .unwrap();

    assert_eq!(delete_expired(&pool).await.unwrap(), 3);

    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    let events: Vec<String> = sqlx::query_scalar("SELECT subject FROM rate_limit_events")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
    assert_eq!(events, vec!["new"]);
    let mut invited: Vec<String> = sqlx::query_scalar("SELECT email FROM invitations")
        .fetch_all(&pool)
        .await
        .unwrap();
    invited.sort();
    assert_eq!(invited, vec!["accepted@x.org", "recent@x.org"]);
}
