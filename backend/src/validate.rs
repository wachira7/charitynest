//! Input validation for request bodies. Each function returns the cleaned-up value
//! or a 400 Bad Request explaining what is wrong.

use crate::error::AppError;

fn bad(msg: &str) -> AppError {
    AppError::BadRequest(msg.to_string())
}

/// Trimmed and lowercased; must look like `local@domain.tld`.
pub fn email(input: &str) -> Result<String, AppError> {
    let email = input.trim().to_lowercase();
    let valid = email.len() <= 254
        && matches!(email.split_once('@'), Some((local, domain))
            if !local.is_empty() && domain.contains('.') && !domain.contains('@')
                && !domain.starts_with('.') && !domain.ends_with('.'));
    if valid {
        Ok(email)
    } else {
        Err(bad("invalid email address"))
    }
}

/// 10 to 128 characters. Length beats complexity rules; a passphrase is fine.
pub fn password(input: &str) -> Result<(), AppError> {
    match input.chars().count() {
        10..=128 => Ok(()),
        _ => Err(bad("password must be 10 to 128 characters")),
    }
}

/// A display name: trimmed, 1 to 100 characters.
pub fn name(input: &str, field: &str) -> Result<String, AppError> {
    let name = input.trim();
    match name.chars().count() {
        1..=100 => Ok(name.to_string()),
        _ => Err(AppError::BadRequest(format!(
            "{field} must be 1 to 100 characters"
        ))),
    }
}

/// Optional free text: trimmed, blank becomes `None`, at most `max` characters.
pub fn optional_text(
    input: Option<&str>,
    field: &str,
    max: usize,
) -> Result<Option<String>, AppError> {
    let Some(text) = input.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > max {
        return Err(AppError::BadRequest(format!(
            "{field} must be at most {max} characters"
        )));
    }
    Ok(Some(text.to_string()))
}

/// Optional email: blank becomes `None`, otherwise as [`email`].
pub fn optional_email(input: Option<&str>) -> Result<Option<String>, AppError> {
    match input.map(str::trim).filter(|e| !e.is_empty()) {
        Some(e) => email(e).map(Some),
        None => Ok(None),
    }
}

/// Optional phone number such as `+254 712 345 678`: digits, spaces and `+-()`,
/// with 7 to 15 digits. Blank becomes `None`.
pub fn optional_phone(input: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(phone) = input.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let allowed = phone
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')'));
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    if allowed && (7..=15).contains(&digits) {
        Ok(Some(phone.to_string()))
    } else {
        Err(bad("invalid phone number"))
    }
}

/// A positive decimal number written as a string, e.g. `"0.25"` or `"1500"`, with at
/// most `max_decimals` decimal places. Strings rather than JSON numbers, because most
/// JSON parsers turn numbers into 64-bit floats, which can't hold 0.1 exactly, let
/// alone ETH's 18 decimal places.
pub fn positive_decimal(input: &str, field: &str, max_decimals: usize) -> Result<String, AppError> {
    let text = input.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits_only = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    let well_formed = (1..=30).contains(&whole.len())
        && digits_only(whole)
        && digits_only(fraction)
        && fraction.len() <= max_decimals
        && !(text.contains('.') && fraction.is_empty());
    if !well_formed {
        return Err(AppError::BadRequest(format!(
            "{field} must be a positive number written as a string, like \"0.25\", \
             with at most {max_decimals} decimal places"
        )));
    }
    if !text.chars().any(|c| matches!(c, '1'..='9')) {
        return Err(AppError::BadRequest(format!(
            "{field} must be more than zero"
        )));
    }
    Ok(text.to_string())
}

/// URL-friendly identifier such as `st-mark-parish`: 3 to 63 lowercase letters,
/// digits and single hyphens, not starting or ending with a hyphen.
pub fn slug(input: &str) -> Result<String, AppError> {
    let slug = input.trim();
    let valid = (3..=63).contains(&slug.len())
        && slug
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.contains("--");
    if valid {
        Ok(slug.to_string())
    } else {
        Err(bad(
            "slug must be 3 to 63 lowercase letters, digits and single hyphens",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails() {
        assert_eq!(email("  Alice@Example.ORG ").unwrap(), "alice@example.org");
        for bad in [
            "",
            "alice",
            "alice@",
            "@example.org",
            "a@b",
            "a@b@c.org",
            "a@.org",
        ] {
            assert!(email(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("st-mark-parish").unwrap(), "st-mark-parish");
        for bad in [
            "ab", "St-Mark", "-mark", "mark-", "st--mark", "st mark", "st_mark",
        ] {
            assert!(slug(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn passwords() {
        assert!(password("short").is_err());
        assert!(password("correct horse battery").is_ok());
    }

    #[test]
    fn optional_fields() {
        assert_eq!(super::optional_text(Some("  "), "notes", 10).unwrap(), None);
        assert_eq!(
            super::optional_text(Some(" hi "), "notes", 10)
                .unwrap()
                .as_deref(),
            Some("hi")
        );
        assert!(super::optional_text(Some("x".repeat(11).as_str()), "notes", 10).is_err());
        assert_eq!(
            super::optional_phone(Some("+254 712 345 678"))
                .unwrap()
                .as_deref(),
            Some("+254 712 345 678")
        );
        assert!(super::optional_phone(Some("call me")).is_err());
        assert!(super::optional_phone(Some("123")).is_err());
        assert_eq!(super::optional_email(Some("")).unwrap(), None);
        assert!(super::optional_email(Some("nope")).is_err());
    }

    #[test]
    fn positive_decimals() {
        let d = |s: &str| super::positive_decimal(s, "amount", 18);
        assert_eq!(d(" 0.25 ").unwrap(), "0.25");
        assert_eq!(d("1500").unwrap(), "1500");
        assert_eq!(d("0.000000000000000001").unwrap(), "0.000000000000000001");
        for bad in [
            "",
            "0",
            "0.000",
            "-1",
            "1.",
            ".5",
            "1e5",
            "1,000",
            "0.0000000000000000001",
            "abc",
        ] {
            assert!(d(bad).is_err(), "{bad:?}");
        }
    }
}
