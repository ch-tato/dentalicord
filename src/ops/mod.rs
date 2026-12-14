//! Operator commands (`dentalicord ops …`).

use sqlx::postgres::PgPoolOptions;

use crate::db::MIGRATOR;

/// Applies pending migrations as the owner role. Returns how many were applied;
/// a second run on an up-to-date database applies none.
pub async fn migrate(owner_database_url: &str) -> anyhow::Result<usize> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let before = applied_count(&pool).await?;
    MIGRATOR.run(&pool).await?;
    let after = applied_count(&pool).await?;
    pool.close().await;
    Ok(after.saturating_sub(before))
}

async fn applied_count(pool: &sqlx::PgPool) -> anyhow::Result<usize> {
    // The bookkeeping table does not exist before the first run.
    let exists: bool = sqlx::query_scalar("SELECT to_regclass('_sqlx_migrations') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !exists {
        return Ok(0);
    }
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM _sqlx_migrations WHERE success")
        .fetch_one(pool)
        .await?;
    Ok(usize::try_from(n)?)
}

/// Creates a new field key file. Refuses to overwrite an existing one.
pub fn gen_keys(key_file: &std::path::Path) -> anyhow::Result<()> {
    crate::crypto::Keyring::generate().save(key_file, true)
}

/// Adds a new key set to the key file, then re-encrypts every encrypted column and
/// rebuilds the blind indexes with it in one transaction. Returns the new key id and
/// how many values were rewritten.
///
/// The file is written first: old key sets stay in it, so nothing becomes unreadable
/// if the database step fails. Rerun with `resume` to finish the database step.
pub async fn rotate_keys(
    owner_database_url: &str,
    key_file: &std::path::Path,
    resume: bool,
) -> anyhow::Result<(u32, u64)> {
    use crate::audit::{self, AuditAction, AuditEntry};
    use crate::crypto::{ENCRYPTED_COLUMNS, Keyring, reencrypt};

    let mut keyring = Keyring::load(key_file)?;
    if !resume {
        keyring.rotate();
        keyring.save(key_file, false)?;
    }
    let id = keyring.current().id;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let mut tx = pool.begin().await?;
    let n = reencrypt(&mut tx, &keyring, ENCRYPTED_COLUMNS).await?;
    audit::record(
        &mut tx,
        &AuditEntry::new(AuditAction::KeyRotate).entity("field_keys", Some(i64::from(id))),
    )
    .await?;
    tx.commit().await?;
    pool.close().await;
    Ok((id, n))
}

/// Returns the escrow sheet for printing and records the print in the audit log.
/// The sheet for the current key set is printed once; `again` allows a reprint
/// (also audited), e.g. when a sealed copy is lost.
pub async fn escrow_print(
    owner_database_url: &str,
    key_file: &std::path::Path,
    again: bool,
) -> anyhow::Result<String> {
    use crate::audit::{self, AuditAction, AuditEntry};

    let keyring = crate::crypto::Keyring::load(key_file)?;
    let id = i64::from(keyring.current().id);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let mut tx = pool.begin().await?;
    let printed: bool = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM audit_log
             WHERE action = 'print' AND entity_type = 'escrow_sheet' AND entity_id = $1) AS "e!""#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    anyhow::ensure!(
        !printed || again,
        "the escrow sheet for key set {id} was already printed; pass --again to reprint"
    );
    let mut entry = AuditEntry::new(AuditAction::Print).entity("escrow_sheet", Some(id));
    if printed {
        entry = entry.reason("reprint");
    }
    audit::record(&mut tx, &entry).await?;
    tx.commit().await?;
    pool.close().await;
    Ok(keyring.escrow_sheet())
}

/// Creates an Admin account (audited, actor none). The password is the one the
/// operator typed, so no change is forced at first login; 2FA enrolment is.
pub async fn create_admin(
    owner_database_url: &str,
    username: &str,
    display_name: &str,
    password: &str,
) -> anyhow::Result<i64> {
    use crate::auth::{ClientInfo, Role, users};

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let mut conn = pool.acquire().await?;
    let created = users::create(
        &mut conn,
        None,
        &ClientInfo::default(),
        &users::NewUser {
            username,
            display_name,
            role: Role::Admin,
            password,
            must_change_password: false,
        },
    )
    .await?;
    drop(conn);
    pool.close().await;
    created.map_err(|e| anyhow::anyhow!("cannot create the admin: {e:?}"))
}

/// Turns 2FA off for a user who lost their authenticator and recovery codes, and ends
/// their sessions. An Admin must enrol again at next login. Audited.
pub async fn reset_2fa(owner_database_url: &str, username: &str) -> anyhow::Result<()> {
    use crate::audit::{self, AuditAction, AuditEntry};
    use crate::auth::{session, users};

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let mut tx = pool.begin().await?;
    let id: Option<i64> = sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE username = $1 FOR UPDATE",
        users::normalize_username(username)
    )
    .fetch_optional(&mut *tx)
    .await?;
    let id = id.ok_or_else(|| anyhow::anyhow!("no user named {username:?}"))?;
    users::clear_totp(&mut tx, id).await?;
    session::delete_for_user(&mut tx, id, None).await?;
    let mut e = AuditEntry::new(AuditAction::Update)
        .entity("app_user", Some(id))
        .reason("ops reset-2fa");
    e.changed_fields = Some(
        ["totp_secret_enc", "totp_enabled", "recovery_codes"]
            .map(String::from)
            .to_vec(),
    );
    audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    pool.close().await;
    Ok(())
}

/// Loads one reference dataset in a single transaction (audited as an import).
pub async fn load_ref(
    owner_database_url: &str,
    kind: crate::refdata::Kind,
    file: Option<&std::path::Path>,
    version: &str,
) -> anyhow::Result<crate::refdata::LoadReport> {
    use crate::audit::{self, AuditAction, AuditEntry};

    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let mut tx = pool.begin().await?;
    let report = crate::refdata::load(&mut tx, kind, file, version).await?;
    if !report.unchanged {
        let mut e = AuditEntry::new(AuditAction::Import)
            .entity("ref_dataset", None)
            .reason(&format!("ops load-ref {}: {}", kind.name(), report.version));
        e.changed_fields = Some(vec![kind.name().to_owned()]);
        audit::record(&mut tx, &e).await?;
    }
    tx.commit().await?;
    pool.close().await;
    Ok(report)
}
