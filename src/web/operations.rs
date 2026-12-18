//! Admin operations (D-088): backup and restore-test status (OPS-02), dead jobs
//! (ARCHITECTURE §7), past exports (OPS-03), the SOPs and paper form (OPS-06, D-042), and
//! the audit log viewer (OPS-01).

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::Deserialize;
use time::{Date, OffsetDateTime};

use super::guard::Ctx;
use super::{AppState, Layout, Result, error_page_tr, local_time_text, render};
use crate::backup::{self, Kind, Target};
use crate::documents::operational::{self, OpDoc};

pub struct RunRow {
    pub finished: String,
    pub kind_id: &'static str,
    pub target_id: &'static str,
    pub status_id: &'static str,
    pub failed: bool,
    pub snapshot: String,
    pub size: String,
    pub error_kind: String,
}

pub struct DeadJobRow {
    pub id: i64,
    pub kind: String,
    pub attempts: i32,
    pub error_kind: String,
    pub finished: String,
}

pub struct ExportRow {
    pub at: String,
    pub detail: String,
}

/// Off-site backup state for the dashboard and the Operations page.
pub struct BackupState {
    pub stale: bool,
    /// Empty when there was never a successful off-site backup.
    pub last_offsite: String,
}

impl BackupState {
    pub async fn load(conn: &mut sqlx::PgConnection) -> anyhow::Result<Self> {
        let last = backup::last_ok(conn, Kind::Backup, Target::Offsite).await?;
        Ok(Self {
            stale: backup::offsite_is_stale(last, OffsetDateTime::now_utc()),
            last_offsite: last.map(local_time_text).unwrap_or_default(),
        })
    }
}

#[derive(Template)]
#[template(path = "operations.html")]
struct OperationsPage {
    l: Layout,
    backup: BackupState,
    last_local: String,
    last_restore_test: String,
    restore_test_failed: bool,
    runs: Vec<RunRow>,
    dead_jobs: Vec<DeadJobRow>,
    exports: Vec<ExportRow>,
}

fn size_text(bytes: Option<i64>) -> String {
    match bytes {
        None => String::new(),
        Some(b) if b < 1024 * 1024 => format!("{} KB", (b + 1023) / 1024),
        Some(b) => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// `GET /operations`
pub async fn page(State(state): State<AppState>, ctx: Ctx) -> Result {
    let mut conn = state.db.acquire().await?;
    let backup_state = BackupState::load(&mut conn).await?;
    let last_local = backup::last_ok(&mut conn, Kind::Backup, Target::Local)
        .await?
        .map(local_time_text)
        .unwrap_or_default();
    let last_test = sqlx::query!(
        r#"SELECT finished_at, status AS "status: backup::Status" FROM backup_run
           WHERE kind = 'restore_test' ORDER BY finished_at DESC, id DESC LIMIT 1"#
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (last_restore_test, restore_test_failed) = match last_test {
        Some(r) => (
            local_time_text(r.finished_at),
            r.status == backup::Status::Failed,
        ),
        None => (String::new(), false),
    };
    let runs = backup::recent(&mut conn, 30).await?;
    let runs = runs
        .into_iter()
        .map(|r| RunRow {
            finished: local_time_text(r.finished_at),
            kind_id: r.kind.message_id(),
            target_id: r.target.message_id(),
            status_id: r.status.message_id(),
            failed: r.status == backup::Status::Failed,
            snapshot: r.snapshot_id.unwrap_or_default(),
            size: size_text(r.bytes),
            error_kind: r.error_kind.unwrap_or_default(),
        })
        .collect();
    let dead_jobs = sqlx::query!(
        r#"SELECT id, kind, attempts, last_error_kind, finished_at FROM job
           WHERE status = 'dead' ORDER BY id DESC LIMIT 50"#
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|j| DeadJobRow {
        id: j.id,
        kind: j.kind,
        attempts: j.attempts,
        error_kind: j.last_error_kind.unwrap_or_default(),
        finished: j.finished_at.map(local_time_text).unwrap_or_default(),
    })
    .collect();
    let exports = sqlx::query!(
        r#"SELECT at, reason FROM audit_log WHERE action = 'export' AND entity_type = 'full_export'
           ORDER BY id DESC LIMIT 20"#
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|e| ExportRow {
        at: local_time_text(e.at),
        detail: e.reason.unwrap_or_default(),
    })
    .collect();
    render(&OperationsPage {
        l: Layout::for_ctx(&ctx),
        backup: backup_state,
        last_local,
        last_restore_test,
        restore_test_failed,
        runs,
        dead_jobs,
        exports,
    })
}

/// `GET /operations/print/{doc}`: an SOP or the paper form, as a PDF.
pub async fn print(State(state): State<AppState>, ctx: Ctx, Path(doc): Path<String>) -> Result {
    let Some(doc) = OpDoc::parse(&doc) else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let mut tx = state.db.begin().await?;
    let (pdf, name) =
        operational::print(&mut tx, &state.files, &ctx.user, &ctx.client, doc).await?;
    tx.commit().await?;
    let mut r = pdf.into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(r)
}

// --- Audit log viewer (OPS-01) ------------------------------------------------------------

/// Every audit action with its label, in the order of the filter list.
const ACTIONS: &[(&str, &str)] = &[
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
];

/// Rows per page.
const PAGE: i64 = 100;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct AuditQuery {
    user: String,
    patient: String,
    action: String,
    from: String,
    to: String,
    /// Show rows older than this id (paging).
    before: String,
}

pub struct AuditRow {
    pub at: String,
    pub user: String,
    pub action_id: &'static str,
    pub entity: String,
    pub patient_id: Option<i64>,
    pub patient_no: String,
    pub fields: String,
    pub reason: String,
    pub ip: String,
}

pub struct Choice {
    pub value: String,
    pub label: String,
    pub selected: bool,
}

#[derive(Template)]
#[template(path = "audit.html")]
struct AuditPage {
    l: Layout,
    q: AuditQuery,
    users: Vec<Choice>,
    actions: Vec<Choice>,
    rows: Vec<AuditRow>,
    /// Query string for the next (older) page, if there is one.
    older: Option<String>,
    invalid: bool,
}

fn parse_date(s: &str) -> Option<Option<Date>> {
    let s = s.trim();
    if s.is_empty() {
        return Some(None);
    }
    Date::parse(s, time::macros::format_description!("[year]-[month]-[day]"))
        .ok()
        .map(Some)
}

fn wib_start(d: Date) -> OffsetDateTime {
    d.midnight().assume_offset(crate::jobs::WIB)
}

/// `GET /audit`: newest first, filtered by user, patient number, action and dates (both
/// ends included, WIB).
pub async fn audit(State(state): State<AppState>, ctx: Ctx, Query(q): Query<AuditQuery>) -> Result {
    let tr = ctx.tr();
    let user_id = q.user.trim().parse::<i64>().ok();
    let patient_no = Some(q.patient.trim().to_uppercase()).filter(|s| !s.is_empty());
    let action = ACTIONS
        .iter()
        .find(|(code, _)| *code == q.action)
        .map(|(code, _)| (*code).to_owned());
    let before = q.before.trim().parse::<i64>().ok();
    let (from, to) = (parse_date(&q.from), parse_date(&q.to));
    let invalid = from.is_none() || to.is_none();
    let from = from.flatten().map(wib_start);
    let to = to.flatten().and_then(|d| d.next_day()).map(wib_start);

    let mut conn = state.db.acquire().await?;
    let users = crate::auth::users::list(&state.db)
        .await?
        .into_iter()
        .map(|u| Choice {
            selected: Some(u.id) == user_id,
            value: u.id.to_string(),
            label: format!("{} ({})", u.display_name, u.username),
        })
        .collect();
    let actions = ACTIONS
        .iter()
        .map(|(code, id)| Choice {
            value: (*code).to_owned(),
            label: tr.t(id),
            selected: q.action == *code,
        })
        .collect();
    let found = if invalid {
        vec![]
    } else {
        sqlx::query!(
            r#"SELECT a.id, a.at, u.display_name AS "user_name?", a.action::text AS "action!",
                      a.entity_type, a.entity_id, a.patient_id, p.patient_no AS "patient_no?",
                      a.changed_fields, a.reason, a.ip
               FROM audit_log a
               LEFT JOIN app_user u ON u.id = a.user_id
               LEFT JOIN patient p ON p.id = a.patient_id
               WHERE ($1::bigint IS NULL OR a.user_id = $1)
                 AND ($2::text IS NULL OR p.patient_no = $2)
                 AND ($3::text IS NULL OR a.action::text = $3)
                 AND ($4::timestamptz IS NULL OR a.at >= $4)
                 AND ($5::timestamptz IS NULL OR a.at < $5)
                 AND ($6::bigint IS NULL OR a.id < $6)
               ORDER BY a.id DESC
               LIMIT $7"#,
            user_id,
            patient_no,
            action,
            from,
            to,
            before,
            PAGE + 1
        )
        .fetch_all(&mut *conn)
        .await?
    };
    let more = found.len() as i64 > PAGE;
    let last_id = found.get(PAGE as usize - 1).map(|r| r.id);
    let rows = found
        .into_iter()
        .take(PAGE as usize)
        .map(|r| AuditRow {
            at: local_time_text(r.at),
            user: r.user_name.unwrap_or_else(|| tr.t("audit-system")),
            action_id: ACTIONS
                .iter()
                .find(|(c, _)| *c == r.action)
                .map_or("audit-action-unknown", |(_, id)| id),
            entity: match (r.entity_type, r.entity_id) {
                (Some(t), Some(i)) => format!("{t} {i}"),
                (Some(t), None) => t,
                _ => String::new(),
            },
            patient_id: r.patient_id,
            patient_no: r.patient_no.unwrap_or_default(),
            fields: r
                .changed_fields
                .and_then(|v| serde_json::from_value::<Vec<String>>(v).ok())
                .map(|f| f.join(", "))
                .unwrap_or_default(),
            reason: r.reason.unwrap_or_default(),
            ip: r.ip.unwrap_or_default(),
        })
        .collect();
    let older = match (more, last_id) {
        (true, Some(id)) => {
            let mut s = form_urlencoded::Serializer::new(String::new());
            for (k, v) in [
                ("user", &q.user),
                ("patient", &q.patient),
                ("action", &q.action),
                ("from", &q.from),
                ("to", &q.to),
            ] {
                if !v.trim().is_empty() {
                    s.append_pair(k, v.trim());
                }
            }
            s.append_pair("before", &id.to_string());
            Some(s.finish())
        }
        _ => None,
    };
    render(&AuditPage {
        l: Layout::for_ctx(&ctx),
        q,
        users,
        actions,
        rows,
        older,
        invalid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_audit_action_has_a_label() {
        // Mirrors the `audit_action` enum: a new action needs a label here.
        assert_eq!(ACTIONS.len(), 23);
    }

    #[test]
    fn sizes() {
        assert_eq!(size_text(None), "");
        assert_eq!(size_text(Some(1)), "1 KB");
        assert_eq!(size_text(Some(3 * 1024 * 1024 / 2)), "1.5 MB");
    }
}
