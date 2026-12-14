//! Server-side sessions: a random 256-bit token in the cookie, its SHA-256 in the database.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use rand::RngExt;
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;

use super::{ClientInfo, Role, SESSION_ABSOLUTE, SESSION_IDLE, User};
use crate::i18n::Locale;

#[derive(Debug, Clone)]
pub struct Session {
    pub token_hash: Vec<u8>,
    pub mfa_passed: bool,
    pub csrf_token: String,
}

/// A random URL-safe token of 256 bits.
pub fn random_token() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    B64URL.encode(bytes)
}

pub fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// Starts a session and returns the cookie token.
pub async fn create(
    conn: &mut PgConnection,
    user_id: i64,
    mfa_passed: bool,
    client: &ClientInfo,
) -> Result<String, sqlx::Error> {
    let token = random_token();
    let now = OffsetDateTime::now_utc();
    sqlx::query!(
        r#"INSERT INTO session (token_hash, user_id, mfa_passed, csrf_token, created_at,
                                last_seen_at, expires_at, user_agent, ip)
           VALUES ($1, $2, $3, $4, $5, $5, $6, $7, $8)"#,
        hash_token(&token),
        user_id,
        mfa_passed,
        random_token(),
        now,
        now + SESSION_ABSOLUTE,
        client.user_agent,
        client.ip,
    )
    .execute(conn)
    .await?;
    Ok(token)
}

/// The session and its user, if the token is valid: not idle for longer than 15 minutes,
/// not older than 12 hours, user still active. Extends the idle timer. An expired session
/// is deleted.
pub async fn load(pool: &PgPool, token: &str) -> Result<Option<(Session, User)>, sqlx::Error> {
    let token_hash = hash_token(token);
    let now = OffsetDateTime::now_utc();
    let Some(r) = sqlx::query!(
        r#"SELECT s.mfa_passed, s.csrf_token, s.last_seen_at, s.expires_at,
                  u.id, u.username, u.display_name, u.role AS "role: Role",
                  u.must_change_password, u.totp_enabled, u.locale AS "locale: Locale",
                  u.is_active
           FROM session s JOIN app_user u ON u.id = s.user_id
           WHERE s.token_hash = $1"#,
        token_hash
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    if now >= r.expires_at || now - r.last_seen_at > SESSION_IDLE || !r.is_active {
        sqlx::query!("DELETE FROM session WHERE token_hash = $1", token_hash)
            .execute(pool)
            .await?;
        return Ok(None);
    }
    sqlx::query!(
        "UPDATE session SET last_seen_at = $2 WHERE token_hash = $1",
        token_hash,
        now
    )
    .execute(pool)
    .await?;
    Ok(Some((
        Session {
            token_hash,
            mfa_passed: r.mfa_passed,
            csrf_token: r.csrf_token,
        },
        User {
            id: r.id,
            username: r.username,
            display_name: r.display_name,
            role: r.role,
            must_change_password: r.must_change_password,
            totp_enabled: r.totp_enabled,
            locale: r.locale,
            is_active: r.is_active,
        },
    )))
}

pub async fn mark_mfa_passed(
    conn: &mut PgConnection,
    token_hash: &[u8],
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE session SET mfa_passed = true WHERE token_hash = $1",
        token_hash
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub async fn delete(conn: &mut PgConnection, token_hash: &[u8]) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM session WHERE token_hash = $1", token_hash)
        .execute(conn)
        .await?;
    Ok(())
}

/// Ends every session of a user except `keep` (e.g. after a password change).
pub async fn delete_for_user(
    conn: &mut PgConnection,
    user_id: i64,
    keep: Option<&[u8]>,
) -> Result<u64, sqlx::Error> {
    let r = sqlx::query!(
        "DELETE FROM session WHERE user_id = $1 AND ($2::bytea IS NULL OR token_hash <> $2)",
        user_id,
        keep
    )
    .execute(conn)
    .await?;
    Ok(r.rows_affected())
}

/// Deletes sessions past their idle or absolute limit. Run by the scheduler.
pub async fn purge_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let now = OffsetDateTime::now_utc();
    let r = sqlx::query!(
        "DELETE FROM session WHERE expires_at <= $1 OR last_seen_at < $2",
        now,
        now - SESSION_IDLE
    )
    .execute(pool)
    .await?;
    Ok(r.rows_affected())
}
