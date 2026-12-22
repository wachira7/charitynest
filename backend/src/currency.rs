//! Currencies an organisation can keep its books in.
//!
//! Amounts are always stored as whole numbers of the currency's smallest unit
//! (`minor_units` decimal places): KES 1,250.50 is stored as `125050`. Never as
//! floating-point numbers, which can't represent most decimal fractions exactly.
//!
//! Donations in other currencies, including crypto such as ETH, are recorded in
//! the organisation's currency with the original amount kept alongside.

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

/// An amount for people to read, e.g. `display(2_300_000, "KES")` is "KES 23,000.00".
pub fn display(amount: i64, code: &str) -> String {
    let minor_units = SUPPORTED
        .iter()
        .find(|currency| currency.code == code)
        .map_or(2, |currency| currency.minor_units);
    let sign = if amount < 0 { "-" } else { "" };
    // `unsigned_abs` gives a u64, so even i64::MIN has a positive value.
    let amount = amount.unsigned_abs();
    let scale = 10_u64.pow(u32::from(minor_units));
    let whole = with_thousands(amount / scale);
    if minor_units == 0 {
        format!("{code} {sign}{whole}")
    } else {
        let width = usize::from(minor_units);
        format!("{code} {sign}{whole}.{:0width$}", amount % scale)
    }
}

/// 1234567 → "1,234,567".
fn with_thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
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

    #[test]
    fn displays_amounts_for_people() {
        assert_eq!(display(2_300_000, "KES"), "KES 23,000.00");
        assert_eq!(display(5, "KES"), "KES 0.05");
        assert_eq!(display(0, "USD"), "USD 0.00");
        assert_eq!(display(-150_050, "KES"), "KES -1,500.50");
        assert_eq!(display(2_500_000, "UGX"), "UGX 2,500,000");
        assert_eq!(display(999, "RWF"), "RWF 999");
    }
}
