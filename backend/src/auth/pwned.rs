//! Rejects passwords that appear in known data breaches, using the Have I Been Pwned
//! "Pwned Passwords" range API (free, no API key).
//!
//! The password never leaves the server. We SHA-1 hash it, send only the first
//! 5 hex characters of the hash, and get back every breached hash starting with
//! them (hundreds of entries). Whether ours is among them is checked locally, so
//! the API never learns the password or even its full hash ("k-anonymity").

use std::time::Duration;

use sha1::{Digest, Sha1};

#[derive(Clone)]
pub enum PwnedPasswords {
    /// No check (tests, or `PWNED_PASSWORDS_URL` set to empty).
    Disabled,
    Api {
        client: reqwest::Client,
        base_url: String,
    },
}

impl PwnedPasswords {
    pub fn api(base_url: &str) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .user_agent("charitynest-api")
            .build()?;
        Ok(PwnedPasswords::Api {
            client,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    /// True if the password appears in a known breach.
    ///
    /// Fails open: if the API is slow or down, this logs a warning and returns false,
    /// so an outage at Have I Been Pwned can't stop people signing up.
    pub async fn is_breached(&self, password: &str) -> bool {
        let PwnedPasswords::Api { client, base_url } = self else {
            return false;
        };

        let hash = sha1_hex(password);
        let (prefix, suffix) = hash.split_at(5);
        let url = format!("{base_url}/range/{prefix}");

        // `Add-Padding` makes every response a similar size, so someone watching the
        // network can't guess the prefix from the response length.
        let response = client.get(&url).header("Add-Padding", "true").send().await;
        let body = match response.and_then(|r| r.error_for_status()) {
            Ok(r) => r.text().await,
            Err(e) => Err(e),
        };
        match body {
            Ok(body) => suffix_listed(&body, suffix),
            Err(e) => {
                tracing::warn!(error = %e, "breached-password check unavailable; allowing password");
                false
            }
        }
    }
}

/// Uppercase hex SHA-1, the format the API uses.
fn sha1_hex(password: &str) -> String {
    Sha1::digest(password.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect()
}

/// The response has one `SUFFIX:COUNT` per line. Padding lines have a count of 0.
fn suffix_listed(body: &str, suffix: &str) -> bool {
    body.lines().any(|line| {
        matches!(line.trim().split_once(':'), Some((s, count))
            if s.eq_ignore_ascii_case(suffix) && count.trim() != "0")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_value() {
        // SHA-1("password"), the most breached password there is.
        assert_eq!(
            sha1_hex("password"),
            "5BAA61E4C9B93F3F0682250B6CF8331B7EE68FD8"
        );
    }

    #[test]
    fn finds_suffix_and_ignores_padding() {
        let body = "1E4C9B93F3F0682250B6CF8331B7EE68FD8:52256179\r\n\
                    0018A45C4D1DEF81644B54AB7F969B88D65:0\r\n";
        assert!(suffix_listed(body, "1E4C9B93F3F0682250B6CF8331B7EE68FD8"));
        // Listed only as padding (count 0): not breached.
        assert!(!suffix_listed(body, "0018A45C4D1DEF81644B54AB7F969B88D65"));
        assert!(!suffix_listed(body, "FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF"));
    }
}
