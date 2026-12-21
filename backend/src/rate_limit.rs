//! Rate limiting for sensitive endpoints, stored in Postgres.
//!
//! Each attempt that should count is recorded as a row in `rate_limit_events`.
//! Before acting, an endpoint counts recent rows for the same subject (an IP, or an
//! email + IP pair) and refuses with 429 Too Many Requests once the limit is reached.
//!
//! Why Postgres rather than memory: in production several copies of the API run
//! behind a load balancer, and an in-memory counter in each copy would let an
//! attacker multiply their attempts by the number of copies.

use sqlx::PgPool;

use crate::error::AppError;

/// At most `max` events per subject within any `window_secs`-second window.
#[derive(Debug, Clone, Copy)]
pub struct Limit {
    pub kind: &'static str,
    pub max: i64,
    pub window_secs: i64,
}

/// Failed logins for one account from one IP. Keyed on the pair, so an attacker
/// elsewhere can't lock the real owner out by failing on purpose.
pub const LOGIN_FAILURES_PER_ACCOUNT_AND_IP: Limit = Limit {
    kind: "login_failure:email_ip",
    max: 5,
    window_secs: 15 * 60,
};

/// Failed logins from one IP across all accounts (password spraying).
pub const LOGIN_FAILURES_PER_IP: Limit = Limit {
    kind: "login_failure:ip",
    max: 50,
    window_secs: 15 * 60,
};

/// New accounts from one IP.
pub const REGISTRATIONS_PER_IP: Limit = Limit {
    kind: "register:ip",
    max: 20,
    window_secs: 60 * 60,
};

/// Password-reset emails for one address (stops inbox flooding).
pub const PASSWORD_RESETS_PER_EMAIL: Limit = Limit {
    kind: "password_reset:email",
    max: 3,
    window_secs: 60 * 60,
};

/// Password-reset requests from one IP.
pub const PASSWORD_RESETS_PER_IP: Limit = Limit {
    kind: "password_reset:ip",
    max: 20,
    window_secs: 60 * 60,
};

/// Invitation emails sent by one organisation (stops a compromised or careless
/// admin account from being used to spam arbitrary addresses).
pub const INVITATIONS_PER_ORG: Limit = Limit {
    kind: "invitation:org",
    max: 50,
    window_secs: 60 * 60,
};

/// Fails with 429 if `subject` has already reached `limit`.
pub async fn check(db: &PgPool, limit: &Limit, subject: &str) -> Result<(), AppError> {
    // Count recent events, and work out when the oldest of them leaves the window.
    let (count, retry_after_secs): (i64, i64) = sqlx::query_as(
        "SELECT count(*),
                COALESCE(CEIL(EXTRACT(EPOCH FROM
                    min(created_at) + make_interval(secs => $3::float8) - now())), 0)::bigint
         FROM rate_limit_events
         WHERE kind = $1 AND subject = $2
           AND created_at > now() - make_interval(secs => $3::float8)",
    )
    .bind(limit.kind)
    .bind(subject)
    .bind(limit.window_secs)
    .fetch_one(db)
    .await?;

    if count >= limit.max {
        Err(AppError::TooManyRequests {
            retry_after_secs: retry_after_secs.max(1) as u64,
        })
    } else {
        Ok(())
    }
}

/// Records one event for `subject`.
pub async fn record(db: &PgPool, limit: &Limit, subject: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO rate_limit_events (kind, subject) VALUES ($1, $2)")
        .bind(limit.kind)
        .bind(subject)
        .execute(db)
        .await?;
    Ok(())
}

/// Forgets past events for `subject` (e.g. failed logins, after a successful one).
pub async fn clear(db: &PgPool, limit: &Limit, subject: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM rate_limit_events WHERE kind = $1 AND subject = $2")
        .bind(limit.kind)
        .bind(subject)
        .execute(db)
        .await?;
    Ok(())
}
