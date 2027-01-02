//! One transaction as the exact text that gets hashed.
//!
//! `record_hash = keccak256(salt ++ text)`, where `text` is compact JSON with the
//! fields below in this order. The API returns the text itself, so anyone can hash
//! it without having to rebuild it.
//!
//! **Never change the fields, their order or their formatting**: months already
//! published would stop verifying. Add a new `version` instead.

use alloy::primitives::{B256, keccak256};
use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::{Serialize, Serializer};
use uuid::Uuid;

/// Left out on purpose: who recorded and approved it (personal data), and the
/// funder's name, which can be edited later; `funder_id` can't.
#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
pub struct Record {
    #[sqlx(skip)]
    pub version: Version1,
    pub organisation_id: Uuid,
    pub transaction_id: Uuid,
    pub direction: String,
    /// In the currency's smallest unit.
    pub amount: i64,
    pub currency: String,
    pub occurred_on: NaiveDate,
    pub funder_id: Option<Uuid>,
    pub payee: Option<String>,
    pub method: String,
    pub reference: Option<String>,
    pub description: String,
    pub original_amount: Option<String>,
    pub original_currency: Option<String>,
    pub fx_rate: Option<String>,
    pub reverses_id: Option<Uuid>,
    #[serde(serialize_with = "micros")]
    pub recorded_at: DateTime<Utc>,
    #[serde(serialize_with = "micros")]
    pub approved_at: DateTime<Utc>,
}

/// Always written as the number 1.
#[derive(Debug, Clone, Copy, Default)]
pub struct Version1;

impl Serialize for Version1 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(1)
    }
}

/// Always six decimals and `Z`, e.g. `2026-12-31T20:59:59.000000Z`.
fn micros<S: Serializer>(time: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&time.to_rfc3339_opts(SecondsFormat::Micros, true))
}

impl Record {
    pub fn to_text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

pub fn hash(salt: &[u8], text: &str) -> B256 {
    keccak256([salt, text.as_bytes()].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// If this fails, already published months no longer verify. Don't update the
    /// expected values: add a new version.
    #[test]
    fn the_format_never_changes() {
        let record = Record {
            version: Version1,
            organisation_id: Uuid::from_u128(1),
            transaction_id: Uuid::from_u128(2),
            direction: "income".into(),
            amount: 7_000_000,
            currency: "KES".into(),
            occurred_on: "2026-12-21".parse().unwrap(),
            funder_id: None,
            payee: None,
            method: "bank".into(),
            reference: Some("LNG-2026-001".into()),
            description: "Grant \"A\" – school".into(),
            original_amount: Some("0.25".into()),
            original_currency: Some("ETH".into()),
            fx_rate: None,
            reverses_id: None,
            recorded_at: "2026-12-31T20:59:59Z".parse().unwrap(),
            approved_at: "2026-12-31T21:00:00.5Z".parse().unwrap(),
        };
        let text = record.to_text().unwrap();
        assert_eq!(
            text,
            concat!(
                r#"{"version":1,"organisation_id":"00000000-0000-0000-0000-000000000001","#,
                r#""transaction_id":"00000000-0000-0000-0000-000000000002","#,
                r#""direction":"income","amount":7000000,"currency":"KES","#,
                r#""occurred_on":"2026-12-21","funder_id":null,"payee":null,"method":"bank","#,
                r#""reference":"LNG-2026-001","description":"Grant \"A\" – school","#,
                r#""original_amount":"0.25","original_currency":"ETH","fx_rate":null,"#,
                r#""reverses_id":null,"recorded_at":"2026-12-31T20:59:59.000000Z","#,
                r#""approved_at":"2026-12-31T21:00:00.500000Z"}"#,
            )
        );
        assert_ne!(hash(&[1; 32], &text), hash(&[2; 32], &text), "salted");
    }
}
