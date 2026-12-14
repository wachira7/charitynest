//! Shared state handed to every handler through Axum's `State` extractor.

use sqlx::PgPool;

/// Cloned once per request, so keep it cheap: `PgPool` is internally an `Arc`,
/// so cloning it copies a pointer, not the connections.
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
}
