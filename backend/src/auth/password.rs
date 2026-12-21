//! Password hashing with Argon2id (the current OWASP recommendation).
//!
//! Hashing is deliberately slow (tens of milliseconds of CPU) to make brute-forcing
//! a leaked hash expensive. Running it directly in an async handler would block a
//! Tokio worker thread, so it runs on the blocking thread pool via `spawn_blocking`.

use std::sync::LazyLock;

use argon2::{
    Argon2,
    password_hash::{PasswordHasher, PasswordVerifier},
};

use crate::error::AppError;

/// Hashes `password` into a self-describing PHC string (`$argon2id$v=19$...`),
/// which contains the algorithm, parameters and random salt.
pub async fn hash(password: String) -> Result<String, AppError> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .hash_password(password.as_bytes())
            .map(|h| h.to_string())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?
    .map_err(|e| AppError::Internal(e.to_string()))
}

/// Checks `password` against a stored PHC string.
pub async fn verify(password: String, stored_hash: String) -> Result<bool, AppError> {
    tokio::task::spawn_blocking(move || {
        Argon2::default()
            .verify_password(password.as_bytes(), stored_hash.as_str())
            .is_ok()
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))
}

/// A real hash of a throwaway password. Login verifies against it when the email
/// does not exist, so "no such user" takes as long as "wrong password" and response
/// times don't reveal which emails are registered.
pub static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    Argon2::default()
        .hash_password(b"not-a-real-password")
        .expect("hash dummy password")
        .to_string()
});

/// Checks a password someone wants to start using (sign-up, reset): the length rule
/// from `validate::password`, then the breached-password check.
pub async fn validate_new(
    pwned: &super::pwned::PwnedPasswords,
    password: &str,
) -> Result<(), AppError> {
    crate::validate::password(password)?;
    if pwned.is_breached(password).await {
        return Err(AppError::BadRequest(
            "this password has appeared in a known data breach; please choose a different one"
                .into(),
        ));
    }
    Ok(())
}
