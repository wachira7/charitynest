//! Periodic clean-up of rows that are no longer useful: expired sessions, old reset
//! tokens, long-expired invitations and old rate-limit events. Run hourly by a background task in `main.rs`.

use std::time::Duration;

use sqlx::PgPool;

/// Deletes expired data; returns how many rows were removed.
pub async fn delete_expired(db: &PgPool) -> Result<u64, sqlx::Error> {
    let mut removed = 0;
    for sql in [
        "DELETE FROM sessions WHERE expires_at < now()",
        "DELETE FROM password_resets WHERE expires_at < now() - interval '1 day'",
        // Unused invitations, a month after they expired. Accepted ones are kept as a
        // record of who invited whom.
        "DELETE FROM invitations WHERE accepted_at IS NULL AND expires_at < now() - interval '30 days'",
        // The longest rate-limit window is one hour; keep a day for investigations.
        "DELETE FROM rate_limit_events WHERE created_at < now() - interval '1 day'",
    ] {
        removed += sqlx::query(sql).execute(db).await?.rows_affected();
    }
    Ok(removed)
}

/// Runs [`delete_expired`] every hour, forever. Start with `tokio::spawn`.
pub async fn run_hourly(db: PgPool) {
    let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
    loop {
        interval.tick().await; // the first tick completes immediately
        match delete_expired(&db).await {
            Ok(removed) => tracing::debug!(removed, "maintenance: deleted expired rows"),
            Err(e) => tracing::warn!(error = %e, "maintenance failed"),
        }
    }
}
