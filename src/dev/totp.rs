//! `dev totp`: the 2FA code of a development user, without an authenticator app.
//! Compiled into debug builds only, so a release binary cannot print codes.

use sqlx::PgPool;

use crate::auth::{totp, users};
use crate::crypto::Keyring;

/// A code the server accepts now for `username`, enrolled or halfway through enrolment.
/// Each time step is accepted once, so after a login this is the next step's code, which
/// the clock-skew window already allows.
pub async fn code(pool: &PgPool, keys: &Keyring, username: &str) -> anyhow::Result<String> {
    let user = sqlx::query!(
        "SELECT id, totp_last_step FROM app_user WHERE username = $1",
        users::normalize_username(username)
    )
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| anyhow::anyhow!("no user named {username:?}"))?;
    let secret = users::totp_secret(pool, keys, user.id)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!("no 2FA secret yet: sign in and open the 2FA setup page first")
        })?;
    let now = users::unix_now();
    for at in [now, now + 30] {
        if let Some(code) = totp::current_code(&secret, at)
            && totp::check(&secret, &code, user.totp_last_step, now).is_some()
        {
            return Ok(code);
        }
    }
    anyhow::bail!("the current codes are already used: wait 30 seconds and try again")
}
