//! TOTP second factor and one-time recovery codes (D-036).

use rand::RngExt;
use totp_rs::{Algorithm, Builder, Secret, Totp};

use super::password;

/// Shown in the authenticator app next to the username.
const ISSUER: &str = "Dentalicord";
pub const RECOVERY_CODE_COUNT: usize = 10;
/// No look-alike characters (0/o, 1/l/i).
const CODE_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// A new random secret, base32.
pub fn new_secret() -> String {
    Builder::new()
        .build()
        .map(|t| t.secret().to_base32())
        .unwrap_or_default()
}

fn totp(secret_b32: &str, username: &str) -> anyhow::Result<Totp> {
    let secret = Secret::try_from_base32(secret_b32)
        .map_err(|e| anyhow::anyhow!("bad TOTP secret: {e:?}"))?;
    Builder::new()
        .with_algorithm(Algorithm::SHA1)
        .with_digits(6)
        .with_step_duration(30)
        .with_skew(1)
        .with_secret(secret)
        .with_issuer(Some(ISSUER))
        .with_account_name(username)
        .build()
        .map_err(|e| anyhow::anyhow!("bad TOTP parameters: {e:?}"))
}

/// The enrolment QR code as a base64 PNG.
pub fn qr_png_base64(secret_b32: &str, username: &str) -> anyhow::Result<String> {
    totp(secret_b32, username)?
        .to_qr_base64()
        .map_err(|e| anyhow::anyhow!("QR code failed: {e:?}"))
}

/// Checks a 6-digit code at `unix_time` (one step of clock skew either way). Returns the
/// accepted time step, which must be later than `last_step`: a code is used only once.
pub fn check(secret_b32: &str, code: &str, last_step: Option<i64>, unix_time: u64) -> Option<i64> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let t = totp(secret_b32, "x").ok()?;
    // Each step of the skew window separately, so a replayed older step cannot hide a
    // valid newer one.
    let origin = unix_time / 30;
    (origin.saturating_sub(1)..=origin + 1)
        .filter(|step| t.generate(step * 30).to_string() == code)
        .filter_map(|step| i64::try_from(step).ok())
        .find(|step| last_step.is_none_or(|last| *step > last))
}

/// The current code, for tests and the setup page's self-check.
pub fn current_code(secret_b32: &str, unix_time: u64) -> Option<String> {
    Some(totp(secret_b32, "x").ok()?.generate(unix_time).to_string())
}

/// `RECOVERY_CODE_COUNT` fresh codes (`xxxxx-xxxxx`, about 49 bits each) and their hashes.
pub async fn new_recovery_codes() -> anyhow::Result<(Vec<String>, Vec<String>)> {
    tokio::task::spawn_blocking(|| {
        let mut rng = rand::rng();
        let codes: Vec<String> = (0..RECOVERY_CODE_COUNT)
            .map(|_| {
                let c: String = (0..10)
                    .map(|_| char::from(CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())]))
                    .collect();
                format!("{}-{}", &c[..5], &c[5..])
            })
            .collect();
        let hashes = codes
            .iter()
            .map(|c| password::hash_blocking(&normalize_recovery(c)))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((codes, hashes))
    })
    .await?
}

/// Lowercase, without spaces or dashes.
pub fn normalize_recovery(code: &str) -> String {
    code.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// A recovery code is 10 letters/digits once normalized; TOTP codes are 6 digits.
pub fn looks_like_recovery_code(input: &str) -> bool {
    normalize_recovery(input).len() == 10
}

/// Index of the hash `code` matches, if any.
pub async fn match_recovery_code(code: &str, hashes: &[String]) -> Option<usize> {
    let code = normalize_recovery(code);
    if code.len() != 10 {
        return None;
    }
    for (i, h) in hashes.iter().enumerate() {
        if password::verify(&code, h).await {
            return Some(i);
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn code_is_accepted_once_and_within_skew() {
        let s = new_secret();
        let now = 1_800_000_000;
        let code = current_code(&s, now).unwrap();
        let step = check(&s, &code, None, now).unwrap();
        assert_eq!(step, i64::try_from(now / 30).unwrap());
        // Replay of the same step is refused.
        assert_eq!(check(&s, &code, Some(step), now), None);
        // Previous step still accepted (clock skew), two steps back is not.
        let prev = current_code(&s, now - 30).unwrap();
        assert!(check(&s, &prev, None, now).is_some());
        let old = current_code(&s, now - 90).unwrap();
        assert_eq!(check(&s, &old, None, now), None);
        assert_eq!(check(&s, "12345", None, now), None);
        assert_eq!(check(&s, "abcdef", None, now), None);
    }

    #[test]
    fn qr_code_renders() {
        let s = new_secret();
        assert!(!qr_png_base64(&s, "drg.ayu").unwrap().is_empty());
    }

    #[tokio::test]
    async fn recovery_codes_match_their_hash_only() {
        let (codes, hashes) = new_recovery_codes().await.unwrap();
        assert_eq!(codes.len(), RECOVERY_CODE_COUNT);
        assert!(looks_like_recovery_code(&codes[3]));
        assert_eq!(
            match_recovery_code(&codes[3].to_uppercase(), &hashes).await,
            Some(3)
        );
        assert_eq!(match_recovery_code("aaaaa-aaaaa", &hashes).await, None);
    }
}
