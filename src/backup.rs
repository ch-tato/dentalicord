//! Backup and restore-test records (OPS-02, D-037, D-088).
//!
//! The host's backup scripts (`deploy/scripts/`) run `pg_dump` and restic; this module
//! holds what the app needs from them: the manifest written into every snapshot, the
//! `backup_run` rows written by `ops record-backup`, the dashboard warning, and the
//! checks `ops verify-restore` runs against a restored copy.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use time::{Duration, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::crypto::{ENCRYPTED_COLUMNS, Keyring};
use crate::files::{Files, Variant, sha256_hex};

/// The off-site copy may be at most this old before Admin is warned (ARCHITECTURE §8).
pub const OFFSITE_MAX_AGE: Duration = Duration::hours(3);

/// Tables whose rows are never deleted: a restored copy must hold at least as many rows
/// as the manifest taken just before the dump.
pub const COUNTED_TABLES: &[&str] = &[
    "audit_log",
    "patient",
    "patient_version",
    "visit",
    "visit_revision",
    "attachment",
    "document",
    "invoice",
    "payment",
    "payment_allocation",
];

/// Mirrors `backup_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type, Serialize, Deserialize)]
#[sqlx(type_name = "backup_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Backup,
    RestoreTest,
}

/// Mirrors `backup_target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type, Serialize, Deserialize)]
#[sqlx(type_name = "backup_target", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Local,
    Offsite,
}

/// Mirrors `backup_status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type, Serialize, Deserialize)]
#[sqlx(type_name = "backup_status", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Failed,
}

impl Kind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "backup" => Some(Self::Backup),
            "restore-test" | "restore_test" => Some(Self::RestoreTest),
            _ => None,
        }
    }
    pub fn message_id(self) -> &'static str {
        match self {
            Self::Backup => "ops-kind-backup",
            Self::RestoreTest => "ops-kind-restore-test",
        }
    }
}

impl Target {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "local" => Some(Self::Local),
            "offsite" => Some(Self::Offsite),
            _ => None,
        }
    }
    pub fn message_id(self) -> &'static str {
        match self {
            Self::Local => "ops-target-local",
            Self::Offsite => "ops-target-offsite",
        }
    }
}

impl Status {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "ok" => Some(Self::Ok),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
    pub fn message_id(self) -> &'static str {
        match self {
            Self::Ok => "ops-status-ok",
            Self::Failed => "ops-status-failed",
        }
    }
}

/// One backup or restore test as the scripts report it.
#[derive(Debug, Clone)]
pub struct NewRun {
    pub kind: Kind,
    pub target: Target,
    pub status: Status,
    pub started_at: OffsetDateTime,
    pub finished_at: OffsetDateTime,
    pub snapshot_id: Option<String>,
    pub bytes: Option<i64>,
    pub error_kind: Option<String>,
}

fn is_error_kind(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn is_snapshot_id(s: &str) -> bool {
    (8..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl NewRun {
    /// The same rules as the table's checks, with readable messages for the operator.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.finished_at >= self.started_at,
            "finished before it started"
        );
        match (self.status, self.error_kind.as_deref()) {
            (Status::Failed, None) => anyhow::bail!("a failed run needs --error-kind"),
            (Status::Ok, Some(_)) => anyhow::bail!("--error-kind is only for a failed run"),
            (_, Some(k)) if !is_error_kind(k) => {
                anyhow::bail!("--error-kind must be 1-64 of a-z, 0-9 and _")
            }
            _ => {}
        }
        if let Some(s) = &self.snapshot_id {
            anyhow::ensure!(is_snapshot_id(s), "--snapshot must be a restic snapshot id");
        }
        if let Some(b) = self.bytes {
            anyhow::ensure!(b >= 0, "--bytes must not be negative");
        }
        Ok(())
    }
}

/// Writes a `backup_run` row and its audit entry (`backup` or `restore_test`, no actor:
/// the host's timer). Returns the row id.
pub async fn record(conn: &mut PgConnection, run: &NewRun) -> anyhow::Result<i64> {
    run.validate()?;
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    // Owner role only (the runtime role may read, not write, backup records), so this
    // query is checked at run time rather than against the runtime role at build time.
    let id: i64 = sqlx::query_scalar(
        r#"INSERT INTO backup_run (kind, target, status, started_at, finished_at, snapshot_id,
                                   bytes, error_kind)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id"#,
    )
    .bind(run.kind)
    .bind(run.target)
    .bind(run.status)
    .bind(run.started_at)
    .bind(run.finished_at)
    .bind(&run.snapshot_id)
    .bind(run.bytes)
    .bind(&run.error_kind)
    .fetch_one(&mut *tx)
    .await?;
    let action = match run.kind {
        Kind::Backup => AuditAction::Backup,
        Kind::RestoreTest => AuditAction::RestoreTest,
    };
    let mut e = AuditEntry::new(action).entity("backup_run", Some(id));
    e.reason = Some(match &run.error_kind {
        Some(k) => format!("failed: {k}"),
        None => "ok".to_owned(),
    });
    audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    Ok(id)
}

/// A recorded run, for the Operations page.
pub struct Run {
    pub id: i64,
    pub kind: Kind,
    pub target: Target,
    pub status: Status,
    pub started_at: OffsetDateTime,
    pub finished_at: OffsetDateTime,
    pub snapshot_id: Option<String>,
    pub bytes: Option<i64>,
    pub error_kind: Option<String>,
}

/// The latest runs, newest first.
pub async fn recent(conn: &mut PgConnection, limit: i64) -> anyhow::Result<Vec<Run>> {
    Ok(sqlx::query_as!(
        Run,
        r#"SELECT id, kind AS "kind: Kind", target AS "target: Target",
                  status AS "status: Status", started_at, finished_at, snapshot_id, bytes,
                  error_kind
           FROM backup_run ORDER BY finished_at DESC, id DESC LIMIT $1"#,
        limit
    )
    .fetch_all(conn)
    .await?)
}

/// When the last successful run of a kind to a target finished.
pub async fn last_ok(
    conn: &mut PgConnection,
    kind: Kind,
    target: Target,
) -> anyhow::Result<Option<OffsetDateTime>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT max(finished_at) FROM backup_run
           WHERE kind = $1 AND target = $2 AND status = 'ok'"#,
        kind as Kind,
        target as Target
    )
    .fetch_one(conn)
    .await?)
}

/// Criterion M6-6: warn when the last successful off-site backup is older than
/// [`OFFSITE_MAX_AGE`] (or there is none).
pub fn offsite_is_stale(last_ok: Option<OffsetDateTime>, now: OffsetDateTime) -> bool {
    last_ok.is_none_or(|t| now - t > OFFSITE_MAX_AGE)
}

// --- Manifest -------------------------------------------------------------------------------

/// Taken just before `pg_dump` and stored in the same snapshot: row counts of the
/// never-deleted tables and the last audit row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub format: u32,
    pub taken_at: String,
    pub counts: std::collections::BTreeMap<String, i64>,
    pub audit_last_id: Option<i64>,
}

pub async fn manifest(conn: &mut PgConnection) -> anyhow::Result<Manifest> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    // One snapshot for every count.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut counts = std::collections::BTreeMap::new();
    for t in COUNTED_TABLES {
        // Table names come from the constant above, never from input.
        let n: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {t}")))
            .fetch_one(&mut *tx)
            .await?;
        counts.insert((*t).to_owned(), n);
    }
    let audit_last_id: Option<i64> = sqlx::query_scalar!("SELECT max(id) FROM audit_log")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Manifest {
        format: 1,
        taken_at: OffsetDateTime::now_utc()
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap_or_default(),
        counts,
        audit_last_id,
    })
}

// --- Restore verification -------------------------------------------------------------------

/// One check of [`verify_restore`]. `detail` holds counts and ids only.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct VerifyReport {
    pub checks: Vec<Check>,
    /// Fingerprints of the key sets used, to compare with the escrow sheet.
    pub key_fingerprints: Vec<(u32, String)>,
}

impl VerifyReport {
    pub fn ok(&self) -> bool {
        self.checks.iter().all(|c| c.ok)
    }
    /// The first failed check, as an `error_kind` for `backup_run`.
    pub fn error_kind(&self) -> Option<String> {
        self.checks
            .iter()
            .find(|c| !c.ok)
            .map(|c| format!("verify_{}", c.name))
    }
}

/// Checks a restored database and file store (criterion M6-4): row counts against the
/// manifest, the audit hash chain, decryption of identifiers with the given keys (blind
/// indexes must match), and a sample of stored PDFs and attachments against their
/// hashes. `samples` bounds the identifier and file checks.
pub async fn verify_restore(
    conn: &mut PgConnection,
    keys: &Keyring,
    files: &Files,
    manifest: &Manifest,
    samples: i64,
) -> anyhow::Result<VerifyReport> {
    let mut checks = vec![];

    // Row counts: never fewer than at manifest time.
    let mut short = vec![];
    for (table, expected) in &manifest.counts {
        anyhow::ensure!(
            COUNTED_TABLES.contains(&table.as_str()),
            "manifest names an unknown table"
        );
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(&mut *conn)
                .await?;
        if n < *expected {
            short.push(format!("{table} {n}<{expected}"));
        }
    }
    let missing_tables: Vec<&str> = COUNTED_TABLES
        .iter()
        .filter(|t| !manifest.counts.contains_key(**t))
        .copied()
        .collect();
    checks.push(Check {
        name: "row_counts",
        ok: short.is_empty() && missing_tables.is_empty(),
        detail: if short.is_empty() && missing_tables.is_empty() {
            format!("{} tables at or above the manifest", manifest.counts.len())
        } else {
            format!(
                "short: {}; not in manifest: {}",
                short.join(", "),
                missing_tables.join(", ")
            )
        },
    });

    // Audit chain.
    let chain = audit::verify(conn).await?;
    let last: Option<i64> = sqlx::query_scalar!("SELECT max(id) FROM audit_log")
        .fetch_one(&mut *conn)
        .await?;
    let reaches = match (manifest.audit_last_id, last) {
        (Some(m), Some(l)) => l >= m,
        (None, _) => true,
        (Some(_), None) => false,
    };
    checks.push(match chain {
        Ok(n) => Check {
            name: "audit_chain",
            ok: reaches,
            detail: format!("{n} rows chained"),
        },
        Err(b) => Check {
            name: "audit_chain",
            ok: false,
            detail: format!("chain breaks at row {}", b.id),
        },
    });

    // Identifiers: decrypt, re-derive the blind index, compare.
    let (mut tried, mut failed) = (0_u64, 0_u64);
    for col in ENCRYPTED_COLUMNS {
        let Some((bidx_col, domain, normalize)) = &col.blind_index else {
            continue;
        };
        let aad = col.aad();
        // Identifiers come from the const list, never from input.
        let rows: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{enc}", "{idx}" FROM "{table}" WHERE "{enc}" IS NOT NULL
               ORDER BY random() LIMIT $1"#,
            enc = col.enc_column,
            idx = bidx_col,
            table = col.table
        )))
        .bind(samples)
        .fetch_all(&mut *conn)
        .await?;
        for (enc, idx) in rows {
            tried += 1;
            let good = keys
                .decrypt(&aad, &enc)
                .ok()
                .is_some_and(|plain| keys.blind_index(domain, &normalize(&plain)) == idx);
            if !good {
                failed += 1;
            }
        }
    }
    checks.push(Check {
        name: "identifiers",
        ok: failed == 0,
        detail: format!("{tried} sampled, {failed} failed"),
    });

    // Files: stored bytes must hash to their key; PDFs must look like PDFs.
    let docs: Vec<String> =
        sqlx::query_scalar("SELECT pdf_storage_key FROM document ORDER BY random() LIMIT $1")
            .bind(samples)
            .fetch_all(&mut *conn)
            .await?;
    let (mut ok_docs, mut bad_docs) = (0, 0);
    for k in &docs {
        match files.get(k, Variant::Original).await {
            Ok(b) if b.starts_with(b"%PDF-") && sha256_hex(&b) == *k => ok_docs += 1,
            _ => bad_docs += 1,
        }
    }
    checks.push(Check {
        name: "pdfs",
        ok: bad_docs == 0,
        detail: format!("{ok_docs} opened, {bad_docs} missing or damaged"),
    });
    let atts: Vec<String> =
        sqlx::query_scalar("SELECT storage_key FROM attachment ORDER BY random() LIMIT $1")
            .bind(samples)
            .fetch_all(&mut *conn)
            .await?;
    let (mut ok_att, mut bad_att) = (0, 0);
    for k in &atts {
        match files.get(k, Variant::Original).await {
            Ok(b) if sha256_hex(&b) == *k => ok_att += 1,
            _ => bad_att += 1,
        }
    }
    checks.push(Check {
        name: "attachments",
        ok: bad_att == 0,
        detail: format!("{ok_att} intact, {bad_att} missing or damaged"),
    });

    Ok(VerifyReport {
        checks,
        key_fingerprints: keys
            .sets()
            .iter()
            .map(|s| (s.id, s.fingerprint()))
            .collect(),
    })
}

/// The report as JSON (printed by `ops verify-restore`).
pub fn report_json(r: &VerifyReport) -> Value {
    json!({
        "ok": r.ok(),
        "checks": r.checks,
        "key_fingerprints": r.key_fingerprints,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_after_three_hours_or_never() {
        let now = OffsetDateTime::now_utc();
        assert!(offsite_is_stale(None, now));
        assert!(!offsite_is_stale(Some(now - Duration::minutes(179)), now));
        assert!(offsite_is_stale(Some(now - Duration::minutes(181)), now));
    }

    #[test]
    fn run_validation() {
        let now = OffsetDateTime::now_utc();
        let ok = NewRun {
            kind: Kind::Backup,
            target: Target::Offsite,
            status: Status::Ok,
            started_at: now - Duration::minutes(2),
            finished_at: now,
            snapshot_id: Some("4f2a9c1d".into()),
            bytes: Some(10),
            error_kind: None,
        };
        assert!(ok.validate().is_ok());
        let mut bad = ok.clone();
        bad.status = Status::Failed;
        assert!(bad.validate().is_err());
        bad.error_kind = Some("restic backup".into());
        assert!(bad.validate().is_err());
        bad.error_kind = Some("restic_backup".into());
        assert!(bad.validate().is_ok());
        let mut bad = ok.clone();
        bad.snapshot_id = Some("not-hex!".into());
        assert!(bad.validate().is_err());
        let mut bad = ok;
        bad.finished_at = bad.started_at - Duration::seconds(1);
        assert!(bad.validate().is_err());
    }
}
