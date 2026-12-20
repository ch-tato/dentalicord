//! User accounts. Users are deactivated, never deleted; every change is audited.

use sqlx::{PgConnection, PgPool};

use super::{ClientInfo, Role, User, password, session};
use crate::audit::{self, AuditAction, AuditEntry};
use crate::crypto::Keyring;
use crate::i18n::Locale;

pub const TOTP_AAD: &str = "app_user.totp_secret_enc";

/// Lowercase, trimmed. Valid usernames are 3–32 of `a-z 0-9 . _ -`.
pub fn normalize_username(s: &str) -> String {
    s.trim().to_lowercase()
}

pub fn valid_username(s: &str) -> bool {
    (3..=32).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b))
}

#[derive(Debug, PartialEq, Eq)]
pub enum CreateError {
    InvalidUsername,
    InvalidDisplayName,
    UsernameTaken,
    Password(password::PolicyError),
}

impl CreateError {
    pub fn message_id(&self) -> &'static str {
        match self {
            CreateError::InvalidUsername => "user-error-username",
            CreateError::InvalidDisplayName => "user-error-display-name",
            CreateError::UsernameTaken => "user-error-taken",
            CreateError::Password(p) => p.message_id(),
        }
    }
}

pub struct NewUser<'a> {
    pub username: &'a str,
    pub display_name: &'a str,
    pub role: Role,
    pub password: &'a str,
    /// True when someone other than the user chose the password.
    pub must_change_password: bool,
}

/// Creates a user (audited as `create`). `actor` is None for `ops create-admin`.
pub async fn create(
    conn: &mut PgConnection,
    actor: Option<i64>,
    client: &ClientInfo,
    new: &NewUser<'_>,
) -> anyhow::Result<Result<i64, CreateError>> {
    let username = normalize_username(new.username);
    if !valid_username(&username) {
        return Ok(Err(CreateError::InvalidUsername));
    }
    let display_name = new.display_name.trim();
    if display_name.is_empty() || display_name.chars().count() > 100 {
        return Ok(Err(CreateError::InvalidDisplayName));
    }
    if let Err(p) = password::check_policy(new.password) {
        return Ok(Err(CreateError::Password(p)));
    }
    let hash = password::hash(new.password).await?;
    let mut tx = sqlx::Connection::begin(conn).await?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO app_user (username, display_name, role, password_hash,
                                 must_change_password, created_by)
           VALUES ($1, $2, $3, $4, $5, $6)
           ON CONFLICT (username) DO NOTHING
           RETURNING id"#,
        username,
        display_name,
        new.role as Role,
        hash,
        new.must_change_password,
        actor
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(id) = id else {
        return Ok(Err(CreateError::UsernameTaken));
    };
    let mut e = client.stamp(AuditEntry::new(AuditAction::Create).entity("app_user", Some(id)));
    e.user_id = actor;
    e.changed_fields = Some(
        ["username", "display_name", "role", "password_hash"]
            .map(String::from)
            .to_vec(),
    );
    if actor.is_none() {
        e.reason = Some("ops create-admin".into());
    }
    audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    Ok(Ok(id))
}

pub async fn by_id(pool: &PgPool, id: i64) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as!(
        User,
        r#"SELECT id, username, display_name, role AS "role: Role", must_change_password,
                  totp_enabled, locale AS "locale: Locale", is_active
           FROM app_user WHERE id = $1"#,
        id
    )
    .fetch_optional(pool)
    .await
}

pub async fn list(pool: &PgPool) -> Result<Vec<User>, sqlx::Error> {
    sqlx::query_as!(
        User,
        r#"SELECT id, username, display_name, role AS "role: Role", must_change_password,
                  totp_enabled, locale AS "locale: Locale", is_active
           FROM app_user ORDER BY is_active DESC, username"#
    )
    .fetch_all(pool)
    .await
}

fn update_entry(actor: i64, target: i64, fields: &[&str], reason: &str) -> AuditEntry {
    let mut e = AuditEntry::new(AuditAction::Update)
        .entity("app_user", Some(target))
        .reason(reason);
    e.user_id = Some(actor);
    e.changed_fields = Some(fields.iter().map(|f| (*f).to_owned()).collect());
    e
}

/// The user changes their own password. Other sessions of the user end.
/// `Ok(Err(None))` means the current password was wrong.
pub async fn change_own_password(
    pool: &PgPool,
    user_id: i64,
    keep_session: &[u8],
    client: &ClientInfo,
    current: &str,
    new: &str,
) -> anyhow::Result<Result<(), Option<password::PolicyError>>> {
    let hash: String =
        sqlx::query_scalar!("SELECT password_hash FROM app_user WHERE id = $1", user_id)
            .fetch_one(pool)
            .await?;
    if !password::verify(current, &hash).await {
        return Ok(Err(None));
    }
    if let Err(p) = password::check_policy(new) {
        return Ok(Err(Some(p)));
    }
    let new_hash = password::hash(new).await?;
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "UPDATE app_user SET password_hash = $2, must_change_password = false WHERE id = $1",
        user_id,
        new_hash
    )
    .execute(&mut *tx)
    .await?;
    session::delete_for_user(&mut tx, user_id, Some(keep_session)).await?;
    audit::record(
        &mut tx,
        &client.stamp(update_entry(
            user_id,
            user_id,
            &["password_hash", "must_change_password"],
            "password_change",
        )),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

#[derive(Debug, PartialEq, Eq)]
pub enum AdminChangeError {
    NotFound,
    /// Admin passwords are not reset from the web (D-036): recovery codes or `ops`.
    NotAssistant,
    /// An Admin cannot deactivate their own account.
    OwnAccount,
    Password(password::PolicyError),
}

/// Admin sets a temporary password for an Assistant: it must be changed at next login,
/// open sessions end and any lockout is lifted.
pub async fn reset_assistant_password(
    pool: &PgPool,
    actor: i64,
    client: &ClientInfo,
    target: i64,
    temporary: &str,
) -> anyhow::Result<Result<(), AdminChangeError>> {
    match by_id(pool, target).await? {
        None => return Ok(Err(AdminChangeError::NotFound)),
        Some(u) if u.role != Role::Assistant => return Ok(Err(AdminChangeError::NotAssistant)),
        Some(_) => {}
    }
    if let Err(p) = password::check_policy(temporary) {
        return Ok(Err(AdminChangeError::Password(p)));
    }
    let hash = password::hash(temporary).await?;
    let mut tx = pool.begin().await?;
    sqlx::query!(
        r#"UPDATE app_user SET password_hash = $2, must_change_password = true,
                  failed_logins = 0, locked_until = NULL
           WHERE id = $1"#,
        target,
        hash
    )
    .execute(&mut *tx)
    .await?;
    session::delete_for_user(&mut tx, target, None).await?;
    audit::record(
        &mut tx,
        &client.stamp(update_entry(
            actor,
            target,
            &[
                "password_hash",
                "must_change_password",
                "failed_logins",
                "locked_until",
            ],
            "password_reset",
        )),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

/// Deactivates (ending the user's sessions) or reactivates an account.
pub async fn set_active(
    pool: &PgPool,
    actor: i64,
    client: &ClientInfo,
    target: i64,
    active: bool,
) -> anyhow::Result<Result<(), AdminChangeError>> {
    if target == actor {
        return Ok(Err(AdminChangeError::OwnAccount));
    }
    let mut tx = pool.begin().await?;
    let n = sqlx::query!(
        "UPDATE app_user SET is_active = $2 WHERE id = $1",
        target,
        active
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Err(AdminChangeError::NotFound));
    }
    if !active {
        session::delete_for_user(&mut tx, target, None).await?;
    }
    let reason = if active { "reactivate" } else { "deactivate" };
    audit::record(
        &mut tx,
        &client.stamp(update_entry(actor, target, &["is_active"], reason)),
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}

pub async fn set_locale(pool: &PgPool, user_id: i64, locale: Locale) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "UPDATE app_user SET locale = $2 WHERE id = $1",
        user_id,
        locale as Locale
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Starts 2FA enrolment: returns the pending secret (not yet enabled), creating one if
/// there is none, so reloading the page keeps the code already scanned.
/// `None` once 2FA is enabled; turning it off comes first.
pub async fn begin_totp_enrolment(
    pool: &PgPool,
    keys: &Keyring,
    user_id: i64,
) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
    let fresh = keys.encrypt(TOTP_AAD, &super::totp::new_secret());
    let enc: Option<Option<Vec<u8>>> = sqlx::query_scalar!(
        r#"UPDATE app_user SET totp_secret_enc = COALESCE(totp_secret_enc, $2)
           WHERE id = $1 AND NOT totp_enabled
           RETURNING totp_secret_enc"#,
        user_id,
        fresh
    )
    .fetch_optional(pool)
    .await?;
    enc.flatten()
        .map(|e| {
            keys.decrypt(TOTP_AAD, &e)
                .map_err(|e| anyhow::anyhow!("{TOTP_AAD}: {e}"))
        })
        .transpose()
}

/// The user's decrypted TOTP secret, enabled or pending.
pub async fn totp_secret(
    pool: &PgPool,
    keys: &Keyring,
    user_id: i64,
) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
    let enc: Option<Vec<u8>> = sqlx::query_scalar!(
        "SELECT totp_secret_enc FROM app_user WHERE id = $1",
        user_id
    )
    .fetch_one(pool)
    .await?;
    enc.map(|e| {
        keys.decrypt(TOTP_AAD, &e)
            .map_err(|e| anyhow::anyhow!("{TOTP_AAD}: {e}"))
    })
    .transpose()
}

/// Finishes enrolment when `code` matches the pending secret: enables 2FA, stores the
/// recovery-code hashes and returns the codes to show once. `None` when the code is wrong.
pub async fn confirm_totp_enrolment(
    pool: &PgPool,
    keys: &Keyring,
    user_id: i64,
    token_hash: &[u8],
    client: &ClientInfo,
    code: &str,
) -> anyhow::Result<Option<Vec<String>>> {
    let Some(secret) = totp_secret(pool, keys, user_id).await? else {
        return Ok(None);
    };
    let Some(step) = super::totp::check(&secret, code, None, unix_now()) else {
        return Ok(None);
    };
    let (codes, hashes) = super::totp::new_recovery_codes().await?;
    let mut tx = pool.begin().await?;
    let n = sqlx::query!(
        r#"UPDATE app_user SET totp_enabled = true, totp_last_step = $2, recovery_codes = $3
           WHERE id = $1 AND NOT totp_enabled AND totp_secret_enc IS NOT NULL"#,
        user_id,
        step,
        serde_json::json!(hashes)
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(None);
    }
    // Enrolling proves the second factor for this session.
    session::mark_mfa_passed(&mut tx, token_hash).await?;
    audit::record(
        &mut tx,
        &client.stamp(update_entry(
            user_id,
            user_id,
            &["totp_secret_enc", "totp_enabled", "recovery_codes"],
            "2fa_enrolled",
        )),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(codes))
}

/// Unused recovery codes of a user with 2FA on; `None` when 2FA is off.
pub async fn recovery_codes_left(pool: &PgPool, user_id: i64) -> anyhow::Result<Option<usize>> {
    let left = sqlx::query_scalar!(
        r#"SELECT CASE WHEN totp_enabled
                       THEN jsonb_array_length(coalesce(recovery_codes, '[]'::jsonb)) END
           FROM app_user WHERE id = $1"#,
        user_id
    )
    .fetch_one(pool)
    .await?;
    Ok(left.and_then(|n| usize::try_from(n).ok()))
}

/// Replaces every recovery code with a fresh set after a current authenticator code
/// (D-098). The old codes stop working at once. The code's time step is recorded like at
/// login, so the same code cannot be used again. `None` when the code is wrong or reused.
pub async fn regenerate_recovery_codes(
    pool: &PgPool,
    keys: &Keyring,
    user_id: i64,
    client: &ClientInfo,
    code: &str,
) -> anyhow::Result<Option<Vec<String>>> {
    let u = sqlx::query!(
        "SELECT totp_enabled, totp_last_step FROM app_user WHERE id = $1",
        user_id
    )
    .fetch_one(pool)
    .await?;
    if !u.totp_enabled {
        return Ok(None);
    }
    let Some(secret) = totp_secret(pool, keys, user_id).await? else {
        return Ok(None);
    };
    let Some(step) = super::totp::check(&secret, code, u.totp_last_step, unix_now()) else {
        return Ok(None);
    };
    let (codes, hashes) = super::totp::new_recovery_codes().await?;
    let mut tx = pool.begin().await?;
    // The step guard makes a concurrent replay of the same code fail.
    let n = sqlx::query!(
        r#"UPDATE app_user SET recovery_codes = $3, totp_last_step = $2
           WHERE id = $1 AND totp_enabled
             AND (totp_last_step IS NULL OR totp_last_step < $2)"#,
        user_id,
        step,
        serde_json::json!(hashes)
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(None);
    }
    audit::record(
        &mut tx,
        &client.stamp(update_entry(
            user_id,
            user_id,
            &["recovery_codes"],
            "recovery_codes_regenerated",
        )),
    )
    .await?;
    tx.commit().await?;
    Ok(Some(codes))
}

/// An Assistant turns 2FA off with a current code. Admins cannot (2FA is mandatory).
pub async fn disable_totp(
    pool: &PgPool,
    keys: &Keyring,
    user: &User,
    client: &ClientInfo,
    code: &str,
) -> anyhow::Result<bool> {
    if user.role != Role::Assistant || !user.totp_enabled {
        return Ok(false);
    }
    let Some(secret) = totp_secret(pool, keys, user.id).await? else {
        return Ok(false);
    };
    if super::totp::check(&secret, code, None, unix_now()).is_none() {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    clear_totp(&mut tx, user.id).await?;
    audit::record(
        &mut tx,
        &client.stamp(update_entry(
            user.id,
            user.id,
            &["totp_secret_enc", "totp_enabled", "recovery_codes"],
            "2fa_disabled",
        )),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

pub(crate) async fn clear_totp(conn: &mut PgConnection, user_id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"UPDATE app_user SET totp_enabled = false, totp_secret_enc = NULL,
                  totp_last_step = NULL, recovery_codes = NULL
           WHERE id = $1"#,
        user_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

pub fn unix_now() -> u64 {
    u64::try_from(time::OffsetDateTime::now_utc().unix_timestamp()).unwrap_or(0)
}
