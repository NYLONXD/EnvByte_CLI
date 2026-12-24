//! Input rules for account fields.
//!
//! Gathered in one place so the same rule cannot drift between signup, reset
//! and profile updates.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};

use crate::error::ApiError;

/// Length of a base64-encoded 32-byte X25519 public key.
pub const ENCODED_PUBLIC_KEY_LEN: usize = 44;

/// Accepts a plain `name@domain` and nothing looser. An address is shown to
/// colleagues as proof of who somebody is, so it must not be able to contain
/// a second one, a display name or anything a terminal acts on.
pub fn normalize_email(value: &str) -> Result<String, ApiError> {
    let value = value.trim().to_lowercase();
    let valid = value.len() <= 254
        && value
            .split_once('@')
            .is_some_and(|(local, domain)| is_plain_local_part(local) && is_domain(domain));
    if !valid {
        return Err(ApiError::BadRequest("invalid email address".to_string()));
    }
    Ok(value)
}

fn is_plain_local_part(value: &str) -> bool {
    value.len() <= 64
        && value.split('.').all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~-".contains(&byte)
                })
        })
}

fn is_domain(value: &str) -> bool {
    value.contains('.')
        && value.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

pub fn validate_username(value: &str) -> Result<(), ApiError> {
    if value.len() < 2
        || value.len() > 64
        || !value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    {
        return Err(ApiError::BadRequest(
            "username must be 2-64 letters, numbers, '-' or '_'".to_string(),
        ));
    }
    Ok(())
}

pub fn validate_password(value: &str) -> Result<(), ApiError> {
    if value.len() < 12 || value.len() > 1024 {
        return Err(ApiError::BadRequest(
            "password must contain between 12 and 1024 characters".to_string(),
        ));
    }
    Ok(())
}

/// Accepts only a base64 32-byte value, so a malformed or oversized key can
/// never reach a collaborator's key-wrapping step.
pub fn validate_public_key(value: &str) -> Result<(), ApiError> {
    let decoded = BASE64
        .decode(value)
        .map_err(|_| ApiError::BadRequest("public key must be base64".to_string()))?;
    if value.len() != ENCODED_PUBLIC_KEY_LEN || decoded.len() != 32 {
        return Err(ApiError::BadRequest(
            "public key must be a 32-byte X25519 key".to_string(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_account_inputs() {
        assert!(
            normalize_email(" User@Example.com ").is_ok_and(|value| value == "user@example.com")
        );
        assert!(normalize_email("bad").is_err());
        assert!(validate_username("valid-user_2").is_ok());
        assert!(validate_username("bad user").is_err());
        assert!(validate_password("long-enough-password").is_ok());
        assert!(validate_password("short").is_err());
    }

    #[test]
    fn accepts_every_ordinary_address() {
        for value in [
            "a@example.com",
            "first.last@mail.example.co.in",
            "dev+envbyte@example.com",
            "o'brien_99@my-company.example",
            "123@456.example",
        ] {
            assert!(normalize_email(value).is_ok(), "refused {value}");
        }
    }

    #[test]
    fn refuses_addresses_that_could_pass_for_another() {
        for value in [
            "ceo@example.com <other@example.net>",
            "ceo@example.com,other@example.net",
            "\"ceo@example.com\"@example.net",
            "dev@example.com\u{1b}[2K",
            "dev@example.com\nother",
            "d\u{435}v@example.com",
            "dev@ex ample.com",
            "dev@-example.com",
            "dev@example..com",
            ".dev@example.com",
            "dev@localhost",
            "@example.com",
            "dev@",
        ] {
            assert!(normalize_email(value).is_err(), "accepted {value:?}");
        }
        assert!(normalize_email(&format!("{}@example.com", "a".repeat(65))).is_err());
        assert!(normalize_email(&format!("a@{}.com", "b.".repeat(130))).is_err());
    }

    #[test]
    fn accepts_only_32_byte_base64_public_keys() {
        assert!(validate_public_key(&BASE64.encode([7_u8; 32])).is_ok());
        assert!(validate_public_key(&BASE64.encode([7_u8; 31])).is_err());
        assert!(validate_public_key(&BASE64.encode([7_u8; 64])).is_err());
        assert!(validate_public_key("not base64!!").is_err());
    }
}
