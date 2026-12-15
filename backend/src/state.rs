//! Shared state handed to every handler through Axum's `State` extractor.

use std::sync::Arc;

use sqlx::PgPool;

use crate::{auth::pwned::PwnedPasswords, config::Config, email::Mailer};

/// Cloned once per request, so keep it cheap: `PgPool` is internally an `Arc`, the
/// mailer and HTTP client are too, and plain settings live behind one `Arc`, so
/// cloning copies a few pointers, never connections or strings.
#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub mailer: Mailer,
    pub pwned: PwnedPasswords,
    pub settings: Arc<Settings>,
}

/// Plain values handlers need from the configuration.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Base URL of the web app, for links in emails (no trailing slash).
    pub app_url: String,
    pub trust_proxy_headers: bool,
}

impl AppState {
    /// Production/development state from configuration.
    pub fn from_config(db: PgPool, config: &Config) -> Result<Self, Box<dyn std::error::Error>> {
        let pwned = match &config.pwned_passwords_url {
            Some(url) => PwnedPasswords::api(url)?,
            None => PwnedPasswords::Disabled,
        };
        Ok(AppState {
            db,
            mailer: Mailer::from_config(config.smtp_url.as_deref(), &config.mail_from)?,
            pwned,
            settings: Arc::new(Settings {
                app_url: config.app_url.clone(),
                trust_proxy_headers: config.trust_proxy_headers,
            }),
        })
    }

    /// State for tests: emails kept in memory, no external breach check.
    pub fn for_tests(db: PgPool) -> Self {
        AppState {
            db,
            mailer: Mailer::memory(),
            pwned: PwnedPasswords::Disabled,
            settings: Arc::new(Settings {
                app_url: "http://app.test".to_string(),
                trust_proxy_headers: false,
            }),
        }
    }
}
