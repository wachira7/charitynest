//! Login sessions: opaque random tokens, stored only as SHA-256 hashes.
//!
//! Why not JWTs? A session row can be deleted to log someone out immediately
//! (logout, password change, suspended account); a JWT stays valid until it expires.
//! We look the session up in Postgres on every request anyway, so we lose nothing.

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

/// How long a login lasts.
pub const SESSION_TTL_DAYS: i32 = 30;

/// 32 random bytes from the operating system, base64url-encoded (43 characters).
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("operating system random number generator");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// What gets stored and looked up: the token itself never touches the database.
pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Creates a session for `user_id` and returns the token to give the client.
pub async fn create(conn: &mut PgConnection, user_id: Uuid) -> Result<String, sqlx::Error> {
    let token = generate_token();
    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at)
         VALUES ($1, $2, now() + make_interval(days => $3))",
    )
    .bind(hash_token(&token))
    .bind(user_id)
    .bind(SESSION_TTL_DAYS)
    .execute(conn)
    .await?;
    Ok(token)
}
