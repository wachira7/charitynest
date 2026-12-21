//! Application configuration, read once from environment variables at startup.

use std::{env, net::SocketAddr};

/// Settings the server needs to boot. Built by [`Config::from_env`].
#[derive(Debug, Clone)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: SocketAddr,
    /// Public URL of the web app, used to build links in emails.
    pub app_url: String,
    /// SMTP server for outgoing email, e.g. `smtp://localhost:1025` (Mailpit).
    /// When unset, emails are written to the log instead of being sent.
    pub smtp_url: Option<String>,
    /// Sender address, e.g. `CharityNest <no-reply@charitynest.org>`.
    pub mail_from: String,
    /// Have I Been Pwned "Pwned Passwords" API. Empty disables the breach check.
    pub pwned_passwords_url: Option<String>,
    /// Take the client IP from `X-Forwarded-For`. Only enable behind a proxy or load
    /// balancer that sets it (e.g. AWS ALB); otherwise clients could fake their IP.
    pub trust_proxy_headers: bool,
}

/// Why the configuration could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("missing environment variable {0}")]
    Missing(&'static str),
    #[error("invalid value for {name}: {reason}")]
    Invalid { name: &'static str, reason: String },
}

impl Config {
    /// Reads configuration from the environment (and a `.env` file, if present).
    pub fn from_env() -> Result<Self, ConfigError> {
        // `.ok()` discards the error: a missing .env file is fine in production,
        // where variables come from the container environment instead.
        dotenvy::dotenv().ok();

        let database_url =
            env::var("DATABASE_URL").map_err(|_| ConfigError::Missing("DATABASE_URL"))?;

        let bind_addr = env::var("BIND_ADDR")
            .unwrap_or_else(|_| "0.0.0.0:8080".to_string())
            .parse()
            .map_err(|e: std::net::AddrParseError| ConfigError::Invalid {
                name: "BIND_ADDR",
                reason: e.to_string(),
            })?;

        let app_url = env::var("APP_URL")
            .unwrap_or_else(|_| "http://localhost:3000".to_string())
            .trim_end_matches('/')
            .to_string();

        let mail_from = env::var("MAIL_FROM")
            .unwrap_or_else(|_| "CharityNest <no-reply@charitynest.local>".to_string());

        // Unset means "use the real API"; set but empty means "disabled".
        let pwned_passwords_url = match env::var("PWNED_PASSWORDS_URL") {
            Err(_) => Some("https://api.pwnedpasswords.com".to_string()),
            Ok(url) => non_empty(url),
        };

        let trust_proxy_headers = match env::var("TRUST_PROXY_HEADERS").as_deref() {
            Err(_) | Ok("" | "false" | "0") => false,
            Ok("true" | "1") => true,
            Ok(other) => {
                return Err(ConfigError::Invalid {
                    name: "TRUST_PROXY_HEADERS",
                    reason: format!("expected true or false, got {other:?}"),
                });
            }
        };

        Ok(Self {
            database_url,
            bind_addr,
            app_url,
            smtp_url: env::var("SMTP_URL").ok().and_then(non_empty),
            mail_from,
            pwned_passwords_url,
            trust_proxy_headers,
        })
    }
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}
