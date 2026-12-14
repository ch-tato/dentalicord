//! Password policy and Argon2id hashing (D-036).

use std::collections::HashSet;
use std::sync::LazyLock;

use argon2::{Argon2, PasswordHasher, PasswordVerifier};

pub const MIN_CHARS: usize = 12;
/// Bounds the hashing cost of a request.
pub const MAX_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    TooShort,
    TooLong,
    Common,
}

impl PolicyError {
    /// Fluent message id.
    pub fn message_id(self) -> &'static str {
        match self {
            PolicyError::TooShort => "password-too-short",
            PolicyError::TooLong => "password-too-long",
            PolicyError::Common => "password-too-common",
        }
    }
}

static COMMON: LazyLock<HashSet<String>> = LazyLock::new(|| {
    include_str!("../../assets/common-passwords.txt")
        .lines()
        .map(|l| l.trim().to_lowercase())
        .filter(|l| !l.is_empty())
        .collect()
});

/// 12+ characters, no composition rules, not on the common-password list.
pub fn check_policy(password: &str) -> Result<(), PolicyError> {
    let n = password.chars().count();
    if n < MIN_CHARS {
        return Err(PolicyError::TooShort);
    }
    if n > MAX_CHARS {
        return Err(PolicyError::TooLong);
    }
    if COMMON.contains(&password.to_lowercase()) {
        return Err(PolicyError::Common);
    }
    Ok(())
}

/// Argon2id PHC string. Runs off the async runtime: hashing takes tens of milliseconds.
pub async fn hash(password: &str) -> anyhow::Result<String> {
    let password = zeroize::Zeroizing::new(password.to_owned());
    tokio::task::spawn_blocking(move || hash_blocking(&password)).await?
}

pub fn hash_blocking(password: &str) -> anyhow::Result<String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("password hashing failed: {e}"))
}

/// True when `password` matches `phc`. A malformed hash never matches.
pub async fn verify(password: &str, phc: &str) -> bool {
    let password = zeroize::Zeroizing::new(password.to_owned());
    let phc = phc.to_owned();
    tokio::task::spawn_blocking(move || verify_blocking(&password, &phc))
        .await
        .unwrap_or(false)
}

pub fn verify_blocking(password: &str, phc: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), phc)
        .is_ok()
}

/// Spends the same time as a real check, so an unknown username is not revealed by timing.
pub async fn verify_dummy(password: &str) {
    static DUMMY: LazyLock<String> =
        LazyLock::new(|| hash_blocking("dummy password for timing").unwrap_or_default());
    let _ = verify(password, &DUMMY).await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn policy_refuses_short_long_and_common_passwords() {
        assert_eq!(check_policy("elevenchars"), Err(PolicyError::TooShort));
        // Characters, not bytes.
        assert_eq!(check_policy("éééééééééééé"), Ok(()));
        assert_eq!(check_policy(&"x".repeat(257)), Err(PolicyError::TooLong));
        // On the list (case-insensitive) and 12+ characters long.
        assert_eq!(check_policy("unbelievable"), Err(PolicyError::Common));
        assert_eq!(check_policy("UnBelievable"), Err(PolicyError::Common));
        assert_eq!(check_policy("kopi susu di teras klinik"), Ok(()));
    }

    #[test]
    fn hash_round_trip() {
        let h = hash_blocking("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_blocking("correct horse battery", &h));
        assert!(!verify_blocking("wrong horse battery", &h));
        assert!(!verify_blocking("x", "not a hash"));
    }
}
