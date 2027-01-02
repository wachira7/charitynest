//! Application configuration, read once from environment variables at startup.

use std::{env, net::SocketAddr};

use crate::anchoring::registry::ChainConfig;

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
    /// Where to publish monthly fingerprints. `None`: months are sealed but not
    /// published.
    pub chain: Option<ChainConfig>,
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
        // A missing .env file is fine in production, where variables come from the
        // container environment instead. A broken one isn't: every setting after the
        // bad line would be ignored. The message leaves the line out (secrets).
        if let Err(e) = dotenvy::dotenv()
            && !e.not_found()
        {
            return Err(ConfigError::Invalid {
                name: ".env",
                reason: "the file has a line that can't be read; values with spaces need \
                         quotes, e.g. MAIL_FROM=\"CharityNest <no-reply@charitynest.local>\""
                    .into(),
            });
        }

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
            chain: chain_config()?,
        })
    }
}

/// The three blockchain settings: all of them, or none.
fn chain_config() -> Result<Option<ChainConfig>, ConfigError> {
    let read = |name| env::var(name).ok().and_then(non_empty);
    let (rpc_url, contract, key) = match (
        read("CHAIN_RPC_URL"),
        read("REGISTRY_ADDRESS"),
        read("PUBLISHER_PRIVATE_KEY"),
    ) {
        (None, None, None) => return Ok(None),
        (Some(url), Some(contract), Some(key)) => (url, contract, key),
        _ => {
            return Err(ConfigError::Invalid {
                name: "CHAIN_RPC_URL",
                reason: "set CHAIN_RPC_URL, REGISTRY_ADDRESS and PUBLISHER_PRIVATE_KEY \
                         together, or none of them"
                    .into(),
            });
        }
    };
    Ok(Some(ChainConfig {
        rpc_url,
        contract: contract.parse().map_err(|_| ConfigError::Invalid {
            name: "REGISTRY_ADDRESS",
            reason: "expected an address like 0x1234... (40 hex digits)".into(),
        })?,
        // The reason leaves the value out: this is a secret.
        publisher: key.parse().map_err(|_| ConfigError::Invalid {
            name: "PUBLISHER_PRIVATE_KEY",
            reason: "expected 64 hex digits".into(),
        })?,
    }))
}

fn non_empty(value: String) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}
