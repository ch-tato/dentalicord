//! Audit log writer and hash-chain check.
//!
//! Each row's `hash` is SHA-256 over the previous row's hash and the row's own fields,
//! so changing, deleting or reordering a row breaks the chain from that row on.
//! Writers serialise on an advisory lock, so the chain has no forks.

use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::crypto::hex;

/// Mirrors the `audit_action` enum in the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "audit_action", rename_all = "snake_case")]
pub enum AuditAction {
    Create,
    View,
    Update,
    Correct,
    ApproveCorrection,
    Finalize,
    Amend,
    Archive,
    Restore,
    Print,
    Void,
    Export,
    ReleaseCopy,
    DataRequest,
    Login,
    LoginFailed,
    Logout,
    Approve,
    Reject,
    Import,
    Backup,
    RestoreTest,
    KeyRotate,
    Search,
}

/// Every audit action with its label, in the order of the filter list.
pub const ACTIONS: &[(&str, &str)] = &[
    ("create", "audit-action-create"),
    ("view", "audit-action-view"),
    ("update", "audit-action-update"),
    ("correct", "audit-action-correct"),
    ("approve_correction", "audit-action-approve-correction"),
    ("finalize", "audit-action-finalize"),
    ("amend", "audit-action-amend"),
    ("archive", "audit-action-archive"),
    ("restore", "audit-action-restore"),
    ("print", "audit-action-print"),
    ("void", "audit-action-void"),
    ("export", "audit-action-export"),
    ("release_copy", "audit-action-release-copy"),
    ("data_request", "audit-action-data-request"),
    ("login", "audit-action-login"),
    ("login_failed", "audit-action-login-failed"),
    ("logout", "audit-action-logout"),
    ("approve", "audit-action-approve"),
    ("reject", "audit-action-reject"),
    ("import", "audit-action-import"),
    ("backup", "audit-action-backup"),
    ("restore_test", "audit-action-restore-test"),
    ("key_rotate", "audit-action-key-rotate"),
    ("search", "audit-action-search"),
];

/// One audit event. Never put patient data in `reason`; name fields, not values.
#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub action: AuditAction,
    pub user_id: Option<i64>,
    pub entity_type: Option<String>,
    pub entity_id: Option<i64>,
    pub patient_id: Option<i64>,
    pub changed_fields: Option<Vec<String>>,
    pub reason: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
}

impl AuditEntry {
    pub fn new(action: AuditAction) -> Self {
        Self {
            action,
            user_id: None,
            entity_type: None,
            entity_id: None,
            patient_id: None,
            changed_fields: None,
            reason: None,
            ip: None,
            user_agent: None,
        }
    }

    pub fn entity(mut self, entity_type: &str, entity_id: Option<i64>) -> Self {
        self.entity_type = Some(entity_type.to_owned());
        self.entity_id = entity_id;
        self
    }

    pub fn reason(mut self, reason: &str) -> Self {
        self.reason = Some(reason.to_owned());
        self
    }
}

/// Arbitrary constant naming the audit-chain advisory lock.
const CHAIN_LOCK: i64 = 0x000a_0d17_c4a1;

fn chain_hash(prev: Option<&str>, at_micros: i64, e: &AuditEntry) -> String {
    let canonical = serde_json::json!([
        prev,
        at_micros,
        e.user_id,
        format!("{:?}", e.action),
        e.entity_type,
        e.entity_id,
        e.patient_id,
        e.changed_fields,
        e.reason,
        e.ip,
        e.user_agent,
    ]);
    hex(&Sha256::digest(canonical.to_string().as_bytes()))
}

fn micros(at: OffsetDateTime) -> i64 {
    i64::try_from(at.unix_timestamp_nanos() / 1000).unwrap_or(i64::MAX)
}

/// Appends an entry. Run it inside the transaction of the action it records, so both
/// commit or neither does. Returns the new row id.
pub async fn record(conn: &mut PgConnection, entry: &AuditEntry) -> Result<i64, sqlx::Error> {
    // A savepoint when the caller is in a transaction; the lock lasts until the outer commit.
    let mut tx = sqlx::Connection::begin(conn).await?;
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", CHAIN_LOCK)
        .execute(&mut *tx)
        .await?;
    let prev: Option<String> =
        sqlx::query_scalar!("SELECT hash FROM audit_log ORDER BY id DESC LIMIT 1")
            .fetch_optional(&mut *tx)
            .await?;
    // PostgreSQL stores microseconds; hash exactly what is stored.
    let now = micros(OffsetDateTime::now_utc());
    let at = OffsetDateTime::from_unix_timestamp_nanos(i128::from(now) * 1000)
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let hash = chain_hash(prev.as_deref(), now, entry);
    let changed = entry.changed_fields.as_ref().map(|f| serde_json::json!(f));
    let id = sqlx::query_scalar!(
        r#"INSERT INTO audit_log
             (at, user_id, action, entity_type, entity_id, patient_id, changed_fields,
              reason, ip, user_agent, prev_hash, hash)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
           RETURNING id"#,
        at,
        entry.user_id,
        entry.action as AuditAction,
        entry.entity_type,
        entry.entity_id,
        entry.patient_id,
        changed,
        entry.reason,
        entry.ip,
        entry.user_agent,
        prev,
        hash
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(id)
}

/// Where the chain first breaks.
#[derive(Debug, PartialEq, Eq)]
pub struct ChainBreak {
    pub id: i64,
}

/// Recomputes the chain from the first row. `Ok(n)` is the number of rows checked.
pub async fn verify(conn: &mut PgConnection) -> Result<Result<u64, ChainBreak>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"SELECT id, at, user_id, action AS "action: AuditAction", entity_type, entity_id,
                  patient_id, changed_fields, reason, ip, user_agent, prev_hash, hash
           FROM audit_log ORDER BY id"#
    )
    .fetch_all(conn)
    .await?;
    let mut prev: Option<String> = None;
    let mut n = 0;
    for r in rows {
        let changed_fields = match r.changed_fields {
            None => None,
            Some(v) => match serde_json::from_value::<Vec<String>>(v) {
                Ok(f) => Some(f),
                Err(_) => return Ok(Err(ChainBreak { id: r.id })),
            },
        };
        let entry = AuditEntry {
            action: r.action,
            user_id: r.user_id,
            entity_type: r.entity_type,
            entity_id: r.entity_id,
            patient_id: r.patient_id,
            changed_fields,
            reason: r.reason,
            ip: r.ip,
            user_agent: r.user_agent,
        };
        if r.prev_hash != prev || chain_hash(prev.as_deref(), micros(r.at), &entry) != r.hash {
            return Ok(Err(ChainBreak { id: r.id }));
        }
        prev = Some(r.hash);
        n += 1;
    }
    Ok(Ok(n))
}
