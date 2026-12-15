//! Step 3.6: procedures (MR-11; D-016, D-021, D-062, D-084). One or more ICD-9-CM codes per
//! visit, each with teeth and surfaces, an optional catalogue item and aftercare text.

use sqlx::PgConnection;

use super::VisitHead;
use super::diagnoses::Outcome;
use super::teeth::Pick;
use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::i18n::Locale;

pub const MAX_PROCEDURES: i64 = 20;
pub const MAX_NOTE: usize = 500;
pub const MAX_AFTERCARE: usize = 2000;

#[derive(Debug, Clone)]
pub struct Procedure {
    pub id: i64,
    pub seq: i16,
    pub code: Option<String>,
    pub title_en: Option<String>,
    pub label_id: Option<String>,
    pub legacy_text: Option<String>,
    pub price_item_id: Option<i64>,
    pub item_name: Option<String>,
    /// The catalogue item requires written consent (D-019).
    pub requires_consent: bool,
    pub bpjs_covered: bool,
    pub quantity: i16,
    pub note: Option<String>,
    pub aftercare: Option<String>,
    pub consent_id: Option<i64>,
    pub teeth: Vec<Pick>,
}

impl Procedure {
    /// The code's label in the UI language (Indonesian label when set).
    pub fn code_label(&self, locale: Locale) -> &str {
        match (locale, &self.label_id, &self.title_en) {
            (Locale::Id, Some(l), _) => l,
            (_, _, Some(t)) => t,
            _ => self.legacy_text.as_deref().unwrap_or_default(),
        }
    }

    /// What the invoice and consent show: the catalogue name, else the code's label
    /// (Indonesian when set, as printed documents are Indonesian).
    pub fn display_name(&self) -> &str {
        self.item_name
            .as_deref()
            .unwrap_or_else(|| self.code_label(Locale::Id))
    }
}

pub async fn list(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Vec<Procedure>> {
    let rows = sqlx::query!(
        r#"SELECT p.id, p.seq, p.icd9cm_code, c.title_en AS "title_en?", c.label_id AS "label_id?",
                  p.legacy_text, p.price_item_id, i.name AS "item_name?",
                  coalesce(i.requires_written_consent, false) AS "requires_consent!",
                  coalesce(i.bpjs_covered, false) AS "bpjs_covered!",
                  p.quantity, p.note, p.aftercare_instructions, p.consent_id
           FROM visit_procedure p
           LEFT JOIN icd9cm_code c ON c.code = p.icd9cm_code
           LEFT JOIN price_item i ON i.id = p.price_item_id
           WHERE p.revision_id = $1 ORDER BY p.seq"#,
        revision_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let teeth = sqlx::query!(
        r#"SELECT procedure_id, tooth_fdi AS "tooth!: i16", surfaces::text
           FROM visit_procedure_tooth WHERE procedure_id = ANY($1) ORDER BY tooth_fdi"#,
        &ids
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Procedure {
            id: r.id,
            seq: r.seq,
            code: r.icd9cm_code,
            title_en: r.title_en,
            label_id: r.label_id,
            legacy_text: r.legacy_text,
            price_item_id: r.price_item_id,
            item_name: r.item_name,
            requires_consent: r.requires_consent,
            bpjs_covered: r.bpjs_covered,
            quantity: r.quantity,
            note: r.note,
            aftercare: r.aftercare_instructions,
            consent_id: r.consent_id,
            teeth: teeth
                .iter()
                .filter(|t| t.procedure_id == r.id)
                .map(|t| Pick {
                    tooth: t.tooth,
                    surfaces: t.surfaces.clone(),
                })
                .collect(),
        })
        .collect())
}

/// A procedure as typed on the form.
#[derive(Debug, Clone, Default)]
pub struct NewProcedure {
    /// Empty: the catalogue item's default code.
    pub code: String,
    pub price_item_id: Option<i64>,
    pub quantity: i16,
    pub teeth: Vec<Pick>,
    pub note: String,
    pub aftercare: String,
}

fn opt(s: &str) -> Option<&str> {
    Some(s.trim()).filter(|s| !s.is_empty())
}

pub(crate) fn audit_entry(
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    action: AuditAction,
    entity: &str,
    id: i64,
    fields: &[&str],
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity(entity, Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(head.patient_id);
    e.changed_fields = Some(fields.iter().map(|f| (*f).to_owned()).collect());
    e
}

pub(crate) async fn touch(
    conn: &mut PgConnection,
    head: &VisitHead,
    actor: &User,
) -> anyhow::Result<()> {
    sqlx::query!(
        "UPDATE visit_revision SET updated_at = now(), updated_by = $2 WHERE id = $1",
        head.revision_id,
        actor.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

fn check_texts(note: &str, aftercare: &str, quantity: i16) -> Option<&'static str> {
    if !(1..=99).contains(&quantity) {
        return Some("proc-error-quantity");
    }
    if note.trim().chars().count() > MAX_NOTE || aftercare.trim().chars().count() > MAX_AFTERCARE {
        return Some("visit-error-too-long");
    }
    None
}

pub async fn add(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &NewProcedure,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    if let Some(e) = check_texts(&new.note, &new.aftercare, new.quantity) {
        return Ok(Outcome::Invalid(e));
    }
    let mut code = opt(&new.code).map(str::to_owned);
    if let Some(item) = new.price_item_id {
        let Some(row) = sqlx::query!(
            "SELECT default_icd9cm_code, is_active FROM price_item WHERE id = $1",
            item
        )
        .fetch_optional(&mut *conn)
        .await?
        else {
            return Ok(Outcome::Invalid("proc-error-item"));
        };
        if !row.is_active {
            return Ok(Outcome::Invalid("proc-error-item"));
        }
        if code.is_none() {
            code = row.default_icd9cm_code;
        }
    }
    let Some(code) = code else {
        return Ok(Outcome::Invalid("proc-error-code"));
    };
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM icd9cm_code WHERE code = $1) AS "e!""#,
        code
    )
    .fetch_one(&mut *conn)
    .await?;
    if !exists {
        return Ok(Outcome::Invalid("proc-error-code"));
    }
    let count = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM visit_procedure WHERE revision_id = $1"#,
        head.revision_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if count >= MAX_PROCEDURES {
        return Ok(Outcome::Invalid("proc-error-too-many"));
    }
    let id = sqlx::query_scalar!(
        r#"INSERT INTO visit_procedure (revision_id, seq, icd9cm_code, price_item_id, quantity,
                                        note, aftercare_instructions)
           VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM visit_procedure
                        WHERE revision_id = $1), $2, $3, $4, $5, $6)
           RETURNING id"#,
        head.revision_id,
        code,
        new.price_item_id,
        new.quantity,
        opt(&new.note),
        opt(&new.aftercare)
    )
    .fetch_one(&mut *conn)
    .await?;
    for p in &new.teeth {
        sqlx::query!(
            r#"INSERT INTO visit_procedure_tooth (procedure_id, tooth_fdi, surfaces)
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
            "visit_procedure",
            id,
            &[
                "icd9cm_code",
                "price_item_id",
                "quantity",
                "teeth",
                "note",
                "aftercare_instructions",
            ],
        ),
    )
    .await?;
    Ok(Outcome::Done)
}

/// Changes the quantity, note and aftercare of a procedure in the draft.
#[allow(clippy::too_many_arguments)]
pub async fn update(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    id: i64,
    quantity: i16,
    note: &str,
    aftercare: &str,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    if let Some(e) = check_texts(note, aftercare, quantity) {
        return Ok(Outcome::Invalid(e));
    }
    let Some(old) = sqlx::query!(
        r#"SELECT quantity, note, aftercare_instructions FROM visit_procedure
           WHERE id = $1 AND revision_id = $2"#,
        id,
        head.revision_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Outcome::NotFound);
    };
    let (note, aftercare) = (opt(note), opt(aftercare));
    let mut changed = vec![];
    if old.quantity != quantity {
        changed.push("quantity");
    }
    if old.note.as_deref() != note {
        changed.push("note");
    }
    if old.aftercare_instructions.as_deref() != aftercare {
        changed.push("aftercare_instructions");
    }
    if changed.is_empty() {
        return Ok(Outcome::Done);
    }
    sqlx::query!(
        r#"UPDATE visit_procedure SET quantity = $2, note = $3, aftercare_instructions = $4
           WHERE id = $1"#,
        id,
        quantity,
        note,
        aftercare
    )
    .execute(&mut *conn)
    .await?;
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Update,
            "visit_procedure",
            id,
            &changed,
        ),
    )
    .await?;
    Ok(Outcome::Done)
}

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
    let n = sqlx::query!(
        "DELETE FROM visit_procedure WHERE id = $1 AND revision_id = $2",
        id,
        head.revision_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::NotFound);
    }
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Update,
            "visit_procedure",
            id,
            &["deleted"],
        ),
    )
    .await?;
    Ok(Outcome::Done)
}
