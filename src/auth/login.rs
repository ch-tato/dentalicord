//! Password and second-factor checks with lockout. Every outcome is audited: `login` on
//! success, `login_failed` with a short reason code otherwise (never the typed username).

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;

use super::{ClientInfo, LOCK_AFTER, LOCK_FOR, password, session, totp, users};
use crate::audit::{self, AuditAction, AuditEntry};
use crate::crypto::Keyring;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Signed in; the cookie token is returned. `mfa_pending` sessions must pass
    /// [`second_factor`] first.
    Session {
        token: String,
        mfa_pending: bool,
    },
    Invalid,
    Locked,
}

async fn audit_failure(
    conn: &mut PgConnection,
    client: &ClientInfo,
    user_id: Option<i64>,
    reason: &str,
) -> Result<(), sqlx::Error> {
    let mut e = client.stamp(AuditEntry::new(AuditAction::LoginFailed).reason(reason));
    e.user_id = user_id;
    if user_id.is_some() {
        e = e.entity("app_user", user_id);
    }
    audit::record(conn, &e).await.map(|_| ())
}

/// Counts a failure and locks the account on the fifth in a row. Returns true if locked.
async fn register_failure(
    conn: &mut PgConnection,
    client: &ClientInfo,
    user_id: i64,
    reason: &str,
) -> Result<bool, sqlx::Error> {
    let lock_until = OffsetDateTime::now_utc() + LOCK_FOR;
    let locked = sqlx::query_scalar!(
        r#"UPDATE app_user SET
             failed_logins = CASE WHEN failed_logins + 1 >= $2 THEN 0 ELSE failed_logins + 1 END,
             locked_until = CASE WHEN failed_logins + 1 >= $2 THEN $3 ELSE locked_until END
           WHERE id = $1
           RETURNING locked_until IS NOT NULL AND locked_until = $3 AS "locked!""#,
        user_id,
        LOCK_AFTER,
        lock_until
    )
    .fetch_one(&mut *conn)
    .await?;
    let reason = if locked {
        format!("{reason},locked")
    } else {
        reason.to_owned()
    };
    audit_failure(conn, client, Some(user_id), &reason).await?;
    Ok(locked)
}

/// Completes a login: clears the failure count and records it.
async fn succeed(
    conn: &mut PgConnection,
    client: &ClientInfo,
    user_id: i64,
    reason: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE app_user SET failed_logins = 0, locked_until = NULL, last_login_at = now()
           WHERE id = $1"#,
        user_id
    )
    .execute(&mut *conn)
    .await?;
    let mut e = client.stamp(AuditEntry::new(AuditAction::Login).entity("app_user", Some(user_id)));
    e.user_id = Some(user_id);
    e.reason = reason.map(str::to_owned);
    audit::record(conn, &e).await.map(|_| ())
}

/// Checks username and password. While an account is locked even the right password is
/// refused. Users with 2FA get a session that only reaches the second-factor page.
pub async fn password_step(
    pool: &PgPool,
    client: &ClientInfo,
    username: &str,
    password_input: &str,
) -> anyhow::Result<Outcome> {
    let username = users::normalize_username(username);
    let row = sqlx::query!(
        r#"SELECT id, password_hash, is_active, totp_enabled,
                  COALESCE(locked_until > now(), false) AS "locked!"
           FROM app_user WHERE username = $1"#,
        username
    )
    .fetch_optional(pool)
    .await?;
    let mut tx = pool.begin().await?;
    let Some(u) = row else {
        password::verify_dummy(password_input).await;
        audit_failure(&mut tx, client, None, "unknown_user").await?;
        tx.commit().await?;
        return Ok(Outcome::Invalid);
    };
    if u.locked {
        audit_failure(&mut tx, client, Some(u.id), "locked").await?;
        tx.commit().await?;
        return Ok(Outcome::Locked);
    }
    if !password::verify(password_input, &u.password_hash).await {
        let locked = register_failure(&mut tx, client, u.id, "wrong_password").await?;
        tx.commit().await?;
        return Ok(if locked {
            Outcome::Locked
        } else {
            Outcome::Invalid
        });
    }
    if !u.is_active {
        audit_failure(&mut tx, client, Some(u.id), "inactive").await?;
        tx.commit().await?;
        return Ok(Outcome::Invalid);
    }
    let mfa_pending = u.totp_enabled;
    if !mfa_pending {
        succeed(&mut tx, client, u.id, None).await?;
    }
    let token = session::create(&mut tx, u.id, !mfa_pending, client).await?;
    tx.commit().await?;
    Ok(Outcome::Session { token, mfa_pending })
}

#[derive(Debug, PartialEq, Eq)]
pub enum SecondFactor {
    Passed,
    Invalid,
    /// The account is (now) locked; the pending session has been ended.
    Locked,
}

/// Checks a TOTP code or a one-time recovery code for a session waiting for its second
/// factor. Wrong codes count toward the same lockout as wrong passwords.
pub async fn second_factor(
    pool: &PgPool,
    keys: &Keyring,
    client: &ClientInfo,
    user_id: i64,
    token_hash: &[u8],
    code: &str,
) -> anyhow::Result<SecondFactor> {
    let u = sqlx::query!(
        r#"SELECT totp_secret_enc, totp_last_step, recovery_codes,
                  COALESCE(locked_until > now(), false) AS "locked!"
           FROM app_user WHERE id = $1"#,
        user_id
    )
    .fetch_one(pool)
    .await?;
    let mut tx = pool.begin().await?;
    if u.locked {
        audit_failure(&mut tx, client, Some(user_id), "locked").await?;
        session::delete(&mut tx, token_hash).await?;
        tx.commit().await?;
        return Ok(SecondFactor::Locked);
    }

    if totp::looks_like_recovery_code(code) {
        let hashes: Vec<String> = u
            .recovery_codes
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        if let Some(i) = totp::match_recovery_code(code, &hashes).await {
            // Removes exactly the matched hash; a concurrent use of the same code loses.
            let used = sqlx::query!(
                r#"UPDATE app_user SET recovery_codes = recovery_codes - $2::int
                   WHERE id = $1 AND recovery_codes ->> $2::int = $3"#,
                user_id,
                i32::try_from(i)?,
                hashes[i]
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if used == 1 {
                session::mark_mfa_passed(&mut tx, token_hash).await?;
                succeed(&mut tx, client, user_id, Some("recovery_code")).await?;
                tx.commit().await?;
                return Ok(SecondFactor::Passed);
            }
        }
        return fail_second_factor(tx, client, user_id, token_hash, "wrong_recovery_code").await;
    }

    let secret = u
        .totp_secret_enc
        .map(|e| keys.decrypt(users::TOTP_AAD, &e))
        .transpose()
        .map_err(|e| anyhow::anyhow!("{}: {e}", users::TOTP_AAD))?;
    let step = secret.and_then(|s| totp::check(&s, code, u.totp_last_step, users::unix_now()));
    let Some(step) = step else {
        return fail_second_factor(tx, client, user_id, token_hash, "wrong_totp").await;
    };
    // The step guard makes a concurrent replay of the same code fail.
    let n = sqlx::query!(
        r#"UPDATE app_user SET totp_last_step = $2
           WHERE id = $1 AND (totp_last_step IS NULL OR totp_last_step < $2)"#,
        user_id,
        step
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return fail_second_factor(tx, client, user_id, token_hash, "wrong_totp").await;
    }
    session::mark_mfa_passed(&mut tx, token_hash).await?;
    succeed(&mut tx, client, user_id, None).await?;
    tx.commit().await?;
    Ok(SecondFactor::Passed)
}

async fn fail_second_factor(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    client: &ClientInfo,
    user_id: i64,
    token_hash: &[u8],
    reason: &str,
) -> anyhow::Result<SecondFactor> {
    let locked = register_failure(&mut tx, client, user_id, reason).await?;
    if locked {
        session::delete(&mut tx, token_hash).await?;
    }
    tx.commit().await?;
    Ok(if locked {
        SecondFactor::Locked
    } else {
        SecondFactor::Invalid
    })
}

/// Ends the session and records the logout.
pub async fn logout(
    pool: &PgPool,
    client: &ClientInfo,
    user_id: i64,
    token_hash: &[u8],
) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    session::delete(&mut tx, token_hash).await?;
    let mut e =
        client.stamp(AuditEntry::new(AuditAction::Logout).entity("app_user", Some(user_id)));
    e.user_id = Some(user_id);
    audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    Ok(())
}
