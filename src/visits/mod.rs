//! Visits: the medical record, steps 3.1–3.8 (MR-01–17; D-038, D-075, D-080).
//!
//! A visit has revisions; all clinical content belongs to a revision. A draft revision is
//! edited step by step (each save audited with field names only); a finalized revision
//! never changes (database triggers). Changes after finalizing are amendments: a new
//! draft revision with a reason ([`lifecycle`]).

pub mod allergy_match;
pub mod consent;
pub mod diagnoses;
pub mod lifecycle;
pub mod odontogram;
pub mod ohis;
pub mod prescription;
pub mod procedures;
pub mod teeth;

use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::patients::identity::Insurance;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "visit_status", rename_all = "snake_case")]
pub enum VisitStatus {
    Draft,
    Finalized,
}

impl VisitStatus {
    pub fn message_id(self) -> &'static str {
        match self {
            VisitStatus::Draft => "visit-status-draft",
            VisitStatus::Finalized => "visit-status-finalized",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "complaint_status", rename_all = "snake_case")]
pub enum ComplaintStatus {
    New,
    Old,
}

impl ComplaintStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "new" => Some(Self::New),
            "old" => Some(Self::Old),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Old => "old",
        }
    }
}

/// A visit with the revision being shown: the draft if there is one, else the current.
#[derive(Debug, Clone)]
pub struct VisitHead {
    pub id: i64,
    pub visit_no: i64,
    pub patient_id: i64,
    pub queue_entry_id: Option<i64>,
    pub visit_at: OffsetDateTime,
    pub insurance: Insurance,
    pub revision_id: i64,
    pub revision_no: i32,
    pub status: VisitStatus,
}

impl VisitHead {
    pub fn is_draft(&self) -> bool {
        self.status == VisitStatus::Draft
    }
}

pub async fn head(conn: &mut PgConnection, visit_id: i64) -> anyhow::Result<Option<VisitHead>> {
    Ok(sqlx::query_as!(
        VisitHead,
        r#"SELECT v.id, v.visit_no, v.patient_id, v.queue_entry_id, v.visit_at,
                  v.insurance_status AS "insurance: Insurance",
                  r.id AS revision_id, r.revision_no, r.status AS "status: VisitStatus"
           FROM visit v
           JOIN LATERAL (SELECT id, revision_no, status FROM visit_revision
                         WHERE visit_id = v.id
                         ORDER BY (status = 'draft') DESC, revision_no DESC LIMIT 1) r ON true
           WHERE v.id = $1"#,
        visit_id
    )
    .fetch_optional(conn)
    .await?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// "Start treatment" on this queue entry.
    Queue(i64),
    /// "Start visit" on the patient page, with the insurance chosen there (pre-filled with
    /// the patient's default) and, for a late entry (D-042, D-084), the real visit time.
    Patient(i64, Option<Insurance>, Option<OffsetDateTime>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenOutcome {
    Opened {
        visit_id: i64,
        created: bool,
    },
    Forbidden,
    NotFound,
    Archived,
    /// The patient has no insurance status and none was chosen.
    NeedsInsurance,
    /// A late entry's visit time is in the future.
    BadLateTime,
}

fn entry(actor: &User, client: &ClientInfo, action: AuditAction, patient_id: i64) -> AuditEntry {
    let mut e = client.stamp(AuditEntry::new(action));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e
}

/// Opens a visit, or returns the patient's open draft visit (at most one, D-075).
pub async fn open(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    source: Source,
) -> anyhow::Result<OpenOutcome> {
    if !actor.is_admin() {
        return Ok(OpenOutcome::Forbidden);
    }
    let mut late_at = None;
    let (patient_id, queue_entry, insurance) = match source {
        Source::Queue(entry_id) => {
            let Some(q) = sqlx::query!(
                r#"SELECT patient_id, visit_insurance_status AS "ins: Insurance"
                   FROM queue_entry WHERE id = $1"#,
                entry_id
            )
            .fetch_optional(&mut *conn)
            .await?
            else {
                return Ok(OpenOutcome::NotFound);
            };
            // A queue entry opens one visit only.
            if let Some(id) =
                sqlx::query_scalar!("SELECT id FROM visit WHERE queue_entry_id = $1", entry_id)
                    .fetch_optional(&mut *conn)
                    .await?
            {
                return Ok(OpenOutcome::Opened {
                    visit_id: id,
                    created: false,
                });
            }
            (q.patient_id, Some(entry_id), Some(q.ins))
        }
        Source::Patient(id, ins, late) => {
            if late.is_some_and(|t| t > OffsetDateTime::now_utc()) {
                return Ok(OpenOutcome::BadLateTime);
            }
            late_at = late;
            (id, None, ins)
        }
    };
    // Serialises visit opening per patient.
    let Some(p) = sqlx::query!(
        r#"SELECT p.archived_at, v.insurance_status AS "ins: Insurance"
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE p.id = $1 FOR UPDATE OF p"#,
        patient_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(OpenOutcome::NotFound);
    };
    if p.archived_at.is_some() {
        return Ok(OpenOutcome::Archived);
    }
    if let Some(id) = sqlx::query_scalar!(
        r#"SELECT v.id FROM visit v JOIN visit_revision r ON r.visit_id = v.id
           WHERE v.patient_id = $1 AND r.revision_no = 1 AND r.status = 'draft'
           ORDER BY v.id DESC LIMIT 1"#,
        patient_id
    )
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(OpenOutcome::Opened {
            visit_id: id,
            created: false,
        });
    }
    let Some(insurance) = insurance.or(p.ins) else {
        return Ok(OpenOutcome::NeedsInsurance);
    };
    let visit_id = sqlx::query_scalar!(
        r#"INSERT INTO visit (patient_id, queue_entry_id, insurance_status, created_by,
                              visit_at, is_late_entry)
           VALUES ($1, $2, $3, $4, coalesce($5, now()), $5 IS NOT NULL) RETURNING id"#,
        patient_id,
        queue_entry,
        insurance as Insurance,
        actor.id,
        late_at
    )
    .fetch_one(&mut *conn)
    .await?;
    let rev = sqlx::query_scalar!(
        r#"INSERT INTO visit_revision (visit_id, revision_no, created_by, updated_by)
           VALUES ($1, 1, $2, $2) RETURNING id"#,
        visit_id,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE visit SET current_revision_id = $2 WHERE id = $1",
        visit_id,
        rev
    )
    .execute(&mut *conn)
    .await?;
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Create, patient_id).entity("visit", Some(visit_id)),
    )
    .await?;
    Ok(OpenOutcome::Opened {
        visit_id,
        created: true,
    })
}

/// Viewing a visit is audited with the patient (criterion M3-9).
pub async fn record_view(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
) -> anyhow::Result<()> {
    audit::record(
        conn,
        &entry(actor, client, AuditAction::View, head.patient_id).entity("visit", Some(head.id)),
    )
    .await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    Unchanged,
    /// The revision is no longer a draft.
    Finalized,
    Invalid(Vec<(&'static str, &'static str)>),
}

/// Marks the draft as edited and audits the change (field names only).
async fn saved(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    step: &str,
    changed: Vec<String>,
) -> anyhow::Result<SaveOutcome> {
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    sqlx::query!(
        "UPDATE visit_revision SET updated_at = now(), updated_by = $2 WHERE id = $1",
        head.revision_id,
        actor.id
    )
    .execute(&mut *conn)
    .await?;
    let mut e = entry(actor, client, AuditAction::Update, head.patient_id)
        .entity(step, Some(head.revision_id));
    e.changed_fields = Some(changed);
    audit::record(conn, &e).await?;
    Ok(SaveOutcome::Saved)
}

fn diff(pairs: &[(&str, bool)]) -> Vec<String> {
    pairs
        .iter()
        .filter(|(_, changed)| *changed)
        .map(|(name, _)| (*name).to_owned())
        .collect()
}

fn too_long(
    errors: &mut Vec<(&'static str, &'static str)>,
    field: &'static str,
    value: &str,
    max: usize,
) {
    if value.chars().count() > max {
        errors.push((field, "visit-error-too-long"));
    }
}

// --- 3.1 Anamnesis -------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Anamnesis {
    pub complaint: String,
    pub since_when: String,
    pub cause: String,
    pub frequency: String,
    pub systemic_disease_history: String,
    pub complaint_status: Option<ComplaintStatus>,
    pub allergy_confirmed: bool,
    pub teeth: Vec<i16>,
}

pub async fn anamnesis(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Anamnesis> {
    let row = sqlx::query!(
        r#"SELECT complaint, since_when, cause, frequency, systemic_disease_history,
                  complaint_status AS "complaint_status: ComplaintStatus", allergy_confirmed
           FROM anamnesis WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    let teeth = sqlx::query_scalar!(
        r#"SELECT tooth_fdi AS "t!: i16" FROM anamnesis_tooth WHERE revision_id = $1
           ORDER BY tooth_fdi"#,
        revision_id
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(match row {
        Some(r) => Anamnesis {
            complaint: r.complaint,
            since_when: r.since_when,
            cause: r.cause,
            frequency: r.frequency,
            systemic_disease_history: r.systemic_disease_history,
            complaint_status: r.complaint_status,
            allergy_confirmed: r.allergy_confirmed,
            teeth,
        },
        None => Anamnesis {
            teeth,
            ..Anamnesis::default()
        },
    })
}

pub async fn save_anamnesis(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &Anamnesis,
) -> anyhow::Result<SaveOutcome> {
    if !head.is_draft() {
        return Ok(SaveOutcome::Finalized);
    }
    let mut errors = vec![];
    too_long(&mut errors, "complaint", &new.complaint, 2000);
    too_long(&mut errors, "since_when", &new.since_when, 200);
    too_long(&mut errors, "cause", &new.cause, 500);
    too_long(&mut errors, "frequency", &new.frequency, 200);
    too_long(
        &mut errors,
        "systemic_disease_history",
        &new.systemic_disease_history,
        2000,
    );
    if new.teeth.iter().any(|t| !teeth::is_fdi(*t)) {
        errors.push(("teeth", "visit-error-teeth"));
    }
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    let old = anamnesis(conn, head.revision_id).await?;
    let changed = diff(&[
        ("complaint", old.complaint != new.complaint),
        ("since_when", old.since_when != new.since_when),
        ("cause", old.cause != new.cause),
        ("frequency", old.frequency != new.frequency),
        (
            "systemic_disease_history",
            old.systemic_disease_history != new.systemic_disease_history,
        ),
        (
            "complaint_status",
            old.complaint_status != new.complaint_status,
        ),
        (
            "allergy_confirmed",
            old.allergy_confirmed != new.allergy_confirmed,
        ),
        ("teeth", old.teeth != new.teeth),
    ]);
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    sqlx::query!(
        r#"INSERT INTO anamnesis (revision_id, complaint, since_when, cause, frequency,
                                  systemic_disease_history, complaint_status, allergy_confirmed,
                                  allergy_confirmed_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CASE WHEN $8 THEN now() END)
           ON CONFLICT (revision_id) DO UPDATE SET complaint = EXCLUDED.complaint,
               since_when = EXCLUDED.since_when, cause = EXCLUDED.cause,
               frequency = EXCLUDED.frequency,
               systemic_disease_history = EXCLUDED.systemic_disease_history,
               complaint_status = EXCLUDED.complaint_status,
               allergy_confirmed = EXCLUDED.allergy_confirmed,
               allergy_confirmed_at = CASE
                   WHEN NOT EXCLUDED.allergy_confirmed THEN NULL
                   ELSE COALESCE(anamnesis.allergy_confirmed_at, now()) END"#,
        head.revision_id,
        new.complaint,
        new.since_when,
        new.cause,
        new.frequency,
        new.systemic_disease_history,
        new.complaint_status as Option<ComplaintStatus>,
        new.allergy_confirmed
    )
    .execute(&mut *conn)
    .await?;
    if old.teeth != new.teeth {
        sqlx::query!(
            "DELETE FROM anamnesis_tooth WHERE revision_id = $1",
            head.revision_id
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            r#"INSERT INTO anamnesis_tooth (revision_id, tooth_fdi)
               SELECT $1, t FROM UNNEST($2::smallint[]) AS t"#,
            head.revision_id,
            &new.teeth
        )
        .execute(&mut *conn)
        .await?;
    }
    saved(conn, actor, client, head, "anamnesis", changed).await
}

// --- 3.2.1 Extra-oral examination ------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extraoral {
    pub facial_asymmetry: String,
    pub facial_swelling: String,
    pub skin_colour: String,
    pub temperature: String,
    pub lymph_node_swelling: String,
}

pub async fn extraoral(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Extraoral> {
    Ok(sqlx::query_as!(
        Extraoral,
        r#"SELECT facial_asymmetry, facial_swelling, skin_colour, temperature, lymph_node_swelling
           FROM extraoral_exam WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(conn)
    .await?
    .unwrap_or_default())
}

pub async fn save_extraoral(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &Extraoral,
) -> anyhow::Result<SaveOutcome> {
    if !head.is_draft() {
        return Ok(SaveOutcome::Finalized);
    }
    let mut errors = vec![];
    let temperature = match temperature_text(&new.temperature) {
        Some(t) => t,
        None => {
            errors.push(("temperature", "exo-error-temperature"));
            new.temperature.clone()
        }
    };
    let new = &Extraoral {
        temperature,
        ..new.clone()
    };
    too_long(&mut errors, "facial_asymmetry", &new.facial_asymmetry, 500);
    too_long(&mut errors, "facial_swelling", &new.facial_swelling, 500);
    too_long(&mut errors, "skin_colour", &new.skin_colour, 500);
    too_long(&mut errors, "temperature", &new.temperature, 500);
    too_long(
        &mut errors,
        "lymph_node_swelling",
        &new.lymph_node_swelling,
        500,
    );
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    let old = extraoral(conn, head.revision_id).await?;
    let changed = diff(&[
        (
            "facial_asymmetry",
            old.facial_asymmetry != new.facial_asymmetry,
        ),
        (
            "facial_swelling",
            old.facial_swelling != new.facial_swelling,
        ),
        ("skin_colour", old.skin_colour != new.skin_colour),
        ("temperature", old.temperature != new.temperature),
        (
            "lymph_node_swelling",
            old.lymph_node_swelling != new.lymph_node_swelling,
        ),
    ]);
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    sqlx::query!(
        r#"INSERT INTO extraoral_exam (revision_id, facial_asymmetry, facial_swelling, skin_colour,
                                       temperature, lymph_node_swelling)
           VALUES ($1, $2, $3, $4, $5, $6)
           ON CONFLICT (revision_id) DO UPDATE SET facial_asymmetry = EXCLUDED.facial_asymmetry,
               facial_swelling = EXCLUDED.facial_swelling, skin_colour = EXCLUDED.skin_colour,
               temperature = EXCLUDED.temperature,
               lymph_node_swelling = EXCLUDED.lymph_node_swelling"#,
        head.revision_id,
        new.facial_asymmetry,
        new.facial_swelling,
        new.skin_colour,
        new.temperature,
        new.lymph_node_swelling
    )
    .execute(&mut *conn)
    .await?;
    saved(conn, actor, client, head, "extraoral_exam", changed).await
}

/// A typed body temperature as stored: a bare number (`36,8`, `36.8`, `37 °C`) becomes
/// `36,8 °C` and must lie within 30–45 °C; any other text (`afebris`) is kept as typed.
/// `None` for a number outside the range.
pub fn temperature_text(s: &str) -> Option<String> {
    let t = s.trim();
    let num = t
        .trim_end_matches(['C', 'c'])
        .trim_end()
        .trim_end_matches('°')
        .trim_end();
    let looks_numeric = !num.is_empty()
        && num
            .chars()
            .all(|c| c.is_ascii_digit() || c == ',' || c == '.')
        && num.chars().filter(|c| *c == ',' || *c == '.').count() <= 1
        && num.starts_with(|c: char| c.is_ascii_digit());
    if !looks_numeric {
        return Some(t.to_owned());
    }
    let value: f64 = num.replace(',', ".").parse().ok()?;
    (30.0..=45.0).contains(&value).then(|| format!("{num} °C"))
}

// --- 3.2.2 Intra-oral examination and OHI-S --------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Intraoral {
    pub gingiva: String,
    pub tongue: String,
    pub palate: String,
    pub pharynx: String,
    pub last_scaling_date: Option<Date>,
}

/// The saved intra-oral exam, or `None` if this revision has none yet.
pub async fn intraoral(
    conn: &mut PgConnection,
    revision_id: i64,
) -> anyhow::Result<Option<Intraoral>> {
    Ok(sqlx::query_as!(
        Intraoral,
        r#"SELECT gingiva, tongue, palate, pharynx, last_scaling_date
           FROM intraoral_exam WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(conn)
    .await?)
}

/// ICD-9-CM code of scaling (D-077).
pub const SCALING_CODE: &str = "96.54";

/// Pre-fill for the last scaling date (D-077, D-084): the later of the latest finalized
/// visit's recorded value and the date of the latest finalized visit with a scaling
/// procedure.
pub async fn last_scaling_prefill(
    conn: &mut PgConnection,
    patient_id: i64,
    except_visit: i64,
) -> anyhow::Result<Option<Date>> {
    let recorded = sqlx::query_scalar!(
        r#"SELECT i.last_scaling_date FROM visit v
           JOIN visit_revision r ON r.id = v.current_revision_id AND r.status = 'finalized'
           JOIN intraoral_exam i ON i.revision_id = r.id
           WHERE v.patient_id = $1 AND v.id <> $2 AND i.last_scaling_date IS NOT NULL
           ORDER BY v.visit_at DESC, v.id DESC LIMIT 1"#,
        patient_id,
        except_visit
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    let procedure = sqlx::query_scalar!(
        r#"SELECT v.visit_at FROM visit v
           JOIN visit_revision r ON r.id = v.current_revision_id AND r.status = 'finalized'
           JOIN visit_procedure p ON p.revision_id = r.id AND p.icd9cm_code = $3
           WHERE v.patient_id = $1 AND v.id <> $2
           ORDER BY v.visit_at DESC LIMIT 1"#,
        patient_id,
        except_visit,
        SCALING_CODE
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(crate::web::local_date);
    Ok(recorded.max(procedure))
}

pub async fn save_intraoral(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &Intraoral,
    scores: &ohis::Scores,
    today: Date,
) -> anyhow::Result<SaveOutcome> {
    if !head.is_draft() {
        return Ok(SaveOutcome::Finalized);
    }
    let mut errors = vec![];
    too_long(&mut errors, "gingiva", &new.gingiva, 1000);
    too_long(&mut errors, "tongue", &new.tongue, 1000);
    too_long(&mut errors, "palate", &new.palate, 1000);
    too_long(&mut errors, "pharynx", &new.pharynx, 1000);
    if new.last_scaling_date.is_some_and(|d| d > today) {
        errors.push(("last_scaling_date", "visit-error-future-date"));
    }
    errors.extend(scores.validate());
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    let existing = intraoral(conn, head.revision_id).await?;
    let exists = existing.is_some();
    let old = existing.unwrap_or_default();
    let old_scores = ohis::load(conn, head.revision_id).await?;
    let mut changed = diff(&[
        ("gingiva", old.gingiva != new.gingiva),
        ("tongue", old.tongue != new.tongue),
        ("palate", old.palate != new.palate),
        ("pharynx", old.pharynx != new.pharynx),
        (
            "last_scaling_date",
            old.last_scaling_date != new.last_scaling_date,
        ),
    ]);
    // Saved once even when empty, so the pre-filled date is kept as entered.
    if !changed.is_empty() || !exists {
        sqlx::query!(
            r#"INSERT INTO intraoral_exam (revision_id, gingiva, tongue, palate, pharynx,
                                           last_scaling_date)
               VALUES ($1, $2, $3, $4, $5, $6)
               ON CONFLICT (revision_id) DO UPDATE SET gingiva = EXCLUDED.gingiva,
                   tongue = EXCLUDED.tongue, palate = EXCLUDED.palate,
                   pharynx = EXCLUDED.pharynx, last_scaling_date = EXCLUDED.last_scaling_date"#,
            head.revision_id,
            new.gingiva,
            new.tongue,
            new.palate,
            new.pharynx,
            new.last_scaling_date
        )
        .execute(&mut *conn)
        .await?;
        if !exists && changed.is_empty() {
            changed.push("intraoral_exam".to_owned());
        }
    }
    if old_scores != *scores {
        ohis::save(conn, head.revision_id, scores).await?;
        changed.push("ohis".to_owned());
    }
    saved(conn, actor, client, head, "intraoral_exam", changed).await
}

/// All of a patient's visits, newest first: (id, no, at, status, primary diagnosis code).
pub struct VisitRow {
    pub id: i64,
    pub visit_no: i64,
    pub visit_at: OffsetDateTime,
    pub status: VisitStatus,
    pub primary_code: Option<String>,
    pub primary_title_en: Option<String>,
    pub primary_label_id: Option<String>,
}

pub async fn list_for_patient(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<Vec<VisitRow>> {
    Ok(sqlx::query_as!(
        VisitRow,
        r#"SELECT v.id, v.visit_no, v.visit_at, r.status AS "status: VisitStatus",
                  d.icd10_code AS "primary_code?", c.title_en AS "primary_title_en?",
                  c.label_id AS "primary_label_id?"
           FROM visit v
           JOIN LATERAL (SELECT id, status FROM visit_revision WHERE visit_id = v.id
                         ORDER BY (status = 'draft') DESC, revision_no DESC LIMIT 1) r ON true
           LEFT JOIN visit_diagnosis d ON d.revision_id = r.id AND d.is_primary
           LEFT JOIN icd10_code c ON c.code = d.icd10_code
           WHERE v.patient_id = $1
           ORDER BY v.visit_at DESC, v.id DESC"#,
        patient_id
    )
    .fetch_all(conn)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::temperature_text;

    #[test]
    fn temperature_numbers_get_the_unit_and_a_range() {
        assert_eq!(temperature_text("36,8").as_deref(), Some("36,8 °C"));
        assert_eq!(temperature_text(" 36.8 ").as_deref(), Some("36.8 °C"));
        assert_eq!(temperature_text("37 °C").as_deref(), Some("37 °C"));
        assert_eq!(temperature_text("37C").as_deref(), Some("37 °C"));
        assert_eq!(temperature_text("368"), None);
        assert_eq!(temperature_text("20"), None);
        assert_eq!(temperature_text("").as_deref(), Some(""));
        assert_eq!(temperature_text("Afebris").as_deref(), Some("Afebris"));
        assert_eq!(temperature_text("Normal").as_deref(), Some("Normal"));
    }
}
