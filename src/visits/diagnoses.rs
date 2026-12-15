//! Step 3.4: diagnoses (MR-09; D-016, D-018, D-076). One or more ICD-10 codes per visit,
//! each linked to zero or more teeth with surfaces (zero = whole mouth); one is primary.

use sqlx::PgConnection;

use super::VisitHead;
use super::teeth::Pick;
use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::i18n::Locale;

pub const MAX_DIAGNOSES: i64 = 20;
pub const MAX_NOTE: usize = 500;

#[derive(Debug, Clone)]
pub struct Diagnosis {
    pub id: i64,
    pub seq: i16,
    pub code: Option<String>,
    pub title_en: Option<String>,
    pub label_id: Option<String>,
    pub legacy_text: Option<String>,
    pub is_primary: bool,
    pub note: Option<String>,
    pub teeth: Vec<Pick>,
}

impl Diagnosis {
    pub fn label(&self, locale: Locale) -> &str {
        match (locale, &self.label_id, &self.title_en) {
            (Locale::Id, Some(l), _) => l,
            (_, _, Some(t)) => t,
            _ => self.legacy_text.as_deref().unwrap_or_default(),
        }
    }
}

pub async fn list(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Vec<Diagnosis>> {
    let rows = sqlx::query!(
        r#"SELECT d.id, d.seq, d.icd10_code, c.title_en AS "title_en?", c.label_id AS "label_id?",
                  d.legacy_text, d.is_primary, d.note
           FROM visit_diagnosis d LEFT JOIN icd10_code c ON c.code = d.icd10_code
           WHERE d.revision_id = $1 ORDER BY d.is_primary DESC, d.seq"#,
        revision_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let teeth = sqlx::query!(
        r#"SELECT diagnosis_id, tooth_fdi AS "tooth!: i16", surfaces::text
           FROM visit_diagnosis_tooth WHERE diagnosis_id = ANY($1) ORDER BY tooth_fdi"#,
        &ids
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Diagnosis {
            id: r.id,
            seq: r.seq,
            code: r.icd10_code,
            title_en: r.title_en,
            label_id: r.label_id,
            legacy_text: r.legacy_text,
            is_primary: r.is_primary,
            note: r.note,
            teeth: teeth
                .iter()
                .filter(|t| t.diagnosis_id == r.id)
                .map(|t| Pick {
                    tooth: t.tooth,
                    surfaces: t.surfaces.clone(),
                })
                .collect(),
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Finalized,
    NotFound,
    /// Message id of the problem.
    Invalid(&'static str),
}

fn audit_entry(
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    action: AuditAction,
    id: i64,
    fields: &[&str],
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity("visit_diagnosis", Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(head.patient_id);
    e.changed_fields = Some(fields.iter().map(|f| (*f).to_owned()).collect());
    e
}

async fn touch(conn: &mut PgConnection, head: &VisitHead, actor: &User) -> anyhow::Result<()> {
    sqlx::query!(
        "UPDATE visit_revision SET updated_at = now(), updated_by = $2 WHERE id = $1",
        head.revision_id,
        actor.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Adds a diagnosis; the first one of the visit becomes primary.
pub async fn add(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    code: &str,
    teeth: &[Pick],
    note: &str,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let note = Some(note.trim()).filter(|n| !n.is_empty());
    if note.is_some_and(|n| n.chars().count() > MAX_NOTE) {
        return Ok(Outcome::Invalid("visit-error-too-long"));
    }
    match sqlx::query_scalar!("SELECT is_billable FROM icd10_code WHERE code = $1", code)
        .fetch_optional(&mut *conn)
        .await?
    {
        None => return Ok(Outcome::Invalid("dx-error-code")),
        Some(false) => return Ok(Outcome::Invalid("dx-error-not-specific")),
        Some(true) => {}
    }
    let (count, has_primary) = {
        let r = sqlx::query!(
            r#"SELECT count(*) AS "n!", bool_or(is_primary) AS primary_set
               FROM visit_diagnosis WHERE revision_id = $1"#,
            head.revision_id
        )
        .fetch_one(&mut *conn)
        .await?;
        (r.n, r.primary_set.unwrap_or(false))
    };
    if count >= MAX_DIAGNOSES {
        return Ok(Outcome::Invalid("dx-error-too-many"));
    }
    let id = sqlx::query_scalar!(
        r#"INSERT INTO visit_diagnosis (revision_id, seq, icd10_code, is_primary, note)
           VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM visit_diagnosis
                        WHERE revision_id = $1), $2, $3, $4)
           RETURNING id"#,
        head.revision_id,
        code,
        !has_primary,
        note
    )
    .fetch_one(&mut *conn)
    .await?;
    for p in teeth {
        sqlx::query!(
            r#"INSERT INTO visit_diagnosis_tooth (diagnosis_id, tooth_fdi, surfaces)
               VALUES ($1, $2, $3)"#,
            id,
            p.tooth,
            p.surfaces
        )
        .execute(&mut *conn)
        .await?;
    }
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Create,
            id,
            &["icd10_code", "teeth", "note"],
        ),
    )
    .await?;
    Ok(Outcome::Done)
}

/// Removes a diagnosis from the draft; if it was primary, the earliest other becomes so.
pub async fn remove(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    id: i64,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let Some(was_primary) = sqlx::query_scalar!(
        "DELETE FROM visit_diagnosis WHERE id = $1 AND revision_id = $2 RETURNING is_primary",
        id,
        head.revision_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Outcome::NotFound);
    };
    if was_primary {
        sqlx::query!(
            r#"UPDATE visit_diagnosis SET is_primary = true
               WHERE id = (SELECT id FROM visit_diagnosis WHERE revision_id = $1
                           ORDER BY seq LIMIT 1)"#,
            head.revision_id
        )
        .execute(&mut *conn)
        .await?;
    }
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(actor, client, head, AuditAction::Update, id, &["deleted"]),
    )
    .await?;
    Ok(Outcome::Done)
}

pub async fn make_primary(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    id: i64,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM visit_diagnosis WHERE id = $1 AND revision_id = $2) AS "e!""#,
        id,
        head.revision_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(Outcome::NotFound);
    }
    sqlx::query!(
        "UPDATE visit_diagnosis SET is_primary = false WHERE revision_id = $1 AND is_primary AND id <> $2",
        head.revision_id,
        id
    )
    .execute(&mut *conn)
    .await?;
    let n = sqlx::query!(
        "UPDATE visit_diagnosis SET is_primary = true WHERE id = $1 AND NOT is_primary",
        id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n > 0 {
        touch(conn, head, actor).await?;
        audit::record(
            conn,
            &audit_entry(
                actor,
                client,
                head,
                AuditAction::Update,
                id,
                &["is_primary"],
            ),
        )
        .await?;
    }
    Ok(Outcome::Done)
}
