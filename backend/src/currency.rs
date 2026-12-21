//! Currencies an organisation can keep its books in.
//!
//! Amounts are always stored as whole numbers of the currency's smallest unit
//! (`minor_units` decimal places): KES 1,250.50 is stored as `125050`. Never as
//! floating-point numbers, which can't represent most decimal fractions exactly.
//!
//! Donations in other currencies, including crypto such as ETH, are recorded in
//! the organisation's currency with the original amount kept alongside (later,
//! with transactions).

use serde::Serialize;
use utoipa::ToSchema;

use crate::error::AppError;

/// The currency new organisations get if they don't choose one.
pub const DEFAULT: &str = "KES";

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
pub struct Currency {
    /// ISO 4217 code.
    #[schema(example = "KES")]
    pub code: &'static str,
    #[schema(example = "Kenyan shilling")]
    pub name: &'static str,
    /// Decimal places: amounts are sent and stored in units of 10^-minor_units.
    #[schema(example = 2)]
    pub minor_units: u8,
}

const fn c(code: &'static str, name: &'static str, minor_units: u8) -> Currency {
    Currency {
        code,
        name,
        minor_units,
    }
}

/// East African currencies first, then other African and major currencies.
pub const SUPPORTED: &[Currency] = &[
    c("KES", "Kenyan shilling", 2),
    c("UGX", "Ugandan shilling", 0),
    c("TZS", "Tanzanian shilling", 2),
    c("RWF", "Rwandan franc", 0),
    c("BIF", "Burundian franc", 0),
    c("ETB", "Ethiopian birr", 2),
    c("SSP", "South Sudanese pound", 2),
    c("NGN", "Nigerian naira", 2),
    c("GHS", "Ghanaian cedi", 2),
    c("ZAR", "South African rand", 2),
    c("USD", "US dollar", 2),
    c("EUR", "Euro", 2),
    c("GBP", "Pound sterling", 2),
];

/// The supported currency with this code (any letter case), or 400.
pub fn parse(code: &str) -> Result<&'static Currency, AppError> {
    let code = code.trim().to_ascii_uppercase();
    SUPPORTED
        .iter()
        .find(|currency| currency.code == code)
        .ok_or_else(|| {
            AppError::BadRequest(format!(
                "unsupported currency {code:?}; see GET /currencies for the list"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_supported_codes_in_any_case() {
        assert_eq!(parse("kes").unwrap().code, "KES");
        assert_eq!(parse(" UGX ").unwrap().minor_units, 0);
        assert!(parse("ETH").is_err(), "books are kept in fiat");
        assert!(parse("KESS").is_err());
    }

    #[test]
    fn default_is_supported_and_codes_are_unique() {
        assert!(parse(DEFAULT).is_ok());
        let mut codes: Vec<_> = SUPPORTED.iter().map(|c| c.code).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), SUPPORTED.len());
    }
}
