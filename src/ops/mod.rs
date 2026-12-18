//! Operator commands (`dentalicord ops …`).

use sqlx::postgres::PgPoolOptions;

/// Applies pending migrations as the owner role. Returns how many were applied;
/// a second run on an up-to-date database applies none.
pub async fn migrate(owner_database_url: &str) -> anyhow::Result<usize> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?;
    let before = applied_count(&pool).await?;
    // After a rollback (D-056) an older image starts against a schema that already has
    // the newer, additive migrations: it must accept them instead of refusing to start.
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.set_ignore_missing(true);
    migrator.run(&pool).await?;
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

async fn owner_pool(owner_database_url: &str) -> anyhow::Result<sqlx::PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(1)
        .connect(owner_database_url)
        .await?)
}

/// Ends sessions: one user's (`Some(username)`) or everyone's (lost device, incident;
/// ARCHITECTURE §11, SECURITY_COMPLIANCE §10). Returns how many were ended. Audited as a
/// `logout` per affected user.
pub async fn revoke_sessions(
    owner_database_url: &str,
    username: Option<&str>,
) -> anyhow::Result<u64> {
    use crate::audit::{self, AuditAction, AuditEntry};
    use crate::auth::users;

    let pool = owner_pool(owner_database_url).await?;
    let mut tx = pool.begin().await?;
    let user_id = match username {
        Some(u) => Some(
            sqlx::query_scalar!(
                "SELECT id FROM app_user WHERE username = $1",
                users::normalize_username(u)
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| anyhow::anyhow!("no user named {u:?}"))?,
        ),
        None => None,
    };
    let ended = sqlx::query!(
        r#"DELETE FROM session WHERE $1::bigint IS NULL OR user_id = $1
           RETURNING user_id"#,
        user_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut users: Vec<i64> = ended.iter().map(|r| r.user_id).collect();
    users.sort_unstable();
    users.dedup();
    for id in users {
        let mut e = AuditEntry::new(AuditAction::Logout)
            .entity("app_user", Some(id))
            .reason("ops revoke-sessions");
        e.user_id = None;
        audit::record(&mut tx, &e).await?;
    }
    tx.commit().await?;
    pool.close().await;
    Ok(ended.len() as u64)
}

/// `ops record-backup`: stores what a backup script or restore test reported.
pub async fn record_backup(
    owner_database_url: &str,
    run: &crate::backup::NewRun,
) -> anyhow::Result<i64> {
    let pool = owner_pool(owner_database_url).await?;
    let mut conn = pool.acquire().await?;
    let id = crate::backup::record(&mut conn, run).await?;
    drop(conn);
    pool.close().await;
    Ok(id)
}

/// `ops backup-manifest`: the row counts stored next to the dump in every snapshot.
pub async fn backup_manifest(owner_database_url: &str) -> anyhow::Result<crate::backup::Manifest> {
    let pool = owner_pool(owner_database_url).await?;
    let mut conn = pool.acquire().await?;
    let m = crate::backup::manifest(&mut conn).await?;
    drop(conn);
    pool.close().await;
    Ok(m)
}

/// `ops verify-restore`: checks a restored copy (scratch database + restored files).
/// Writes nothing to that copy.
pub async fn verify_restore(
    database_url: &str,
    key_file: &std::path::Path,
    files_dir: &std::path::Path,
    manifest_file: &std::path::Path,
    samples: i64,
) -> anyhow::Result<crate::backup::VerifyReport> {
    use anyhow::Context as _;
    let keys = crate::crypto::Keyring::load(key_file)?;
    anyhow::ensure!(
        files_dir.is_dir(),
        "{} is not a directory",
        files_dir.display()
    );
    let files = crate::files::Files::local(files_dir)?;
    let manifest: crate::backup::Manifest = serde_json::from_slice(
        &std::fs::read(manifest_file)
            .with_context(|| format!("reading {}", manifest_file.display()))?,
    )
    .context("the manifest is not valid")?;
    let pool = owner_pool(database_url).await?;
    let mut conn = pool.acquire().await?;
    let report =
        crate::backup::verify_restore(&mut conn, &keys, &files, &manifest, samples).await?;
    drop(conn);
    pool.close().await;
    Ok(report)
}

/// `ops export`: the full export ZIP (OPS-03).
pub async fn export(
    owner_database_url: &str,
    key_file: &std::path::Path,
    files_dir: &std::path::Path,
    out: &std::path::Path,
) -> anyhow::Result<crate::export::Summary> {
    let keys = crate::crypto::Keyring::load(key_file)?;
    anyhow::ensure!(
        files_dir.is_dir(),
        "{} is not a directory",
        files_dir.display()
    );
    let files = crate::files::Files::local(files_dir)?;
    let pool = owner_pool(owner_database_url).await?;
    let mut conn = pool.acquire().await?;
    let s = crate::export::export_to_file(&mut conn, &keys, &files, out).await?;
    drop(conn);
    pool.close().await;
    Ok(s)
}
