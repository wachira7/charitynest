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
}
