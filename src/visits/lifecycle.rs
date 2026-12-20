//! Visit lifecycle (MR-14–17; D-038, D-039, D-047, D-049, D-080, D-084): the next-visit
//! plan, finalizing (by Admin or automatically at 23:59 WIB), amendments as new revisions,
//! the revision history and the diff between revisions.

use sqlx::{PgConnection, PgPool};
use time::{Date, Duration, OffsetDateTime};

use super::consent::{self, Problem};
use super::procedures::{audit_entry, touch};
use super::{SaveOutcome, VisitHead, VisitStatus};
use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::i18n::Locale;
use crate::outbox::{self, OutboxEvent};

/// Corrections later than this after the visit's first save need the facility head's
/// approval (D-049, D-080).
pub const CORRECTION_WINDOW: Duration = Duration::hours(48);
pub const MAX_PLAN: usize = 2000;
pub const MAX_REASON: usize = 1000;

// --- Next-visit plan (MR-14, D-039) ------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub next_visit_plan: String,
    pub next_visit_date: Option<Date>,
}

pub async fn plan(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Plan> {
    let r = sqlx::query!(
        "SELECT next_visit_plan, next_visit_date FROM visit_revision WHERE id = $1",
        revision_id
    )
    .fetch_one(conn)
    .await?;
    Ok(Plan {
        next_visit_plan: r.next_visit_plan.unwrap_or_default(),
        next_visit_date: r.next_visit_date,
    })
}

pub async fn save_plan(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &Plan,
) -> anyhow::Result<SaveOutcome> {
    if !head.is_draft() {
        return Ok(SaveOutcome::Finalized);
    }
    let mut errors = vec![];
    if new.next_visit_plan.chars().count() > MAX_PLAN {
        errors.push(("next_visit_plan", "visit-error-too-long"));
    }
    let visit_day = crate::web::local_date(head.visit_at);
    if new.next_visit_date.is_some_and(|d| d < visit_day) {
        errors.push(("next_visit_date", "plan-error-date"));
    }
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    let old = plan(conn, head.revision_id).await?;
    let mut changed = vec![];
    if old.next_visit_plan != new.next_visit_plan {
        changed.push("next_visit_plan");
    }
    if old.next_visit_date != new.next_visit_date {
        changed.push("next_visit_date");
    }
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    let text = Some(new.next_visit_plan.as_str()).filter(|t| !t.is_empty());
    sqlx::query!(
        r#"UPDATE visit_revision SET next_visit_plan = $2, next_visit_date = $3
           WHERE id = $1"#,
        head.revision_id,
        text,
        new.next_visit_date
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
            "visit_revision",
            head.revision_id,
            &changed,
        ),
    )
    .await?;
    Ok(SaveOutcome::Saved)
}

// --- Finalizing (MR-15, D-080) ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocker {
    Consent(Problem),
    /// A late amendment without the facility head's approval.
    LateApproval,
    /// The patient's allergies were never asked (D-091).
    AllergyNotAsked,
}

impl Blocker {
    pub fn message_id(&self) -> &'static str {
        match self {
            Blocker::Consent(Problem::FlaggedNotCovered(_)) => "fin-block-consent",
            Blocker::Consent(Problem::Refused) => "fin-block-refused",
            Blocker::Consent(Problem::SelfPayNotSigned) => "fin-block-self-pay",
            Blocker::LateApproval => "fin-block-late",
            Blocker::AllergyNotAsked => "fin-block-allergy",
        }
    }

    /// Names of the procedures concerned, if any.
    pub fn detail(&self) -> String {
        match self {
            Blocker::Consent(Problem::FlaggedNotCovered(names)) => names.join(", "),
            _ => String::new(),
        }
    }
}

/// When the visit was first saved (D-049: the window runs from there).
pub async fn first_saved(conn: &mut PgConnection, visit_id: i64) -> anyhow::Result<OffsetDateTime> {
    Ok(
        sqlx::query_scalar!("SELECT created_at FROM visit WHERE id = $1", visit_id)
            .fetch_one(conn)
            .await?,
    )
}

/// An amendment finalized now would be a late correction (D-080: measured at finalize).
pub async fn is_late(
    conn: &mut PgConnection,
    head: &VisitHead,
    now: OffsetDateTime,
) -> anyhow::Result<bool> {
    if head.revision_no <= 1 {
        return Ok(false);
    }
    Ok(now - first_saved(conn, head.id).await? > CORRECTION_WINDOW)
}

/// What stops the draft from being finalized now.
pub async fn blockers(
    conn: &mut PgConnection,
    head: &VisitHead,
    approve_late: bool,
    now: OffsetDateTime,
) -> anyhow::Result<Vec<Blocker>> {
    let mut out: Vec<Blocker> = consent::problems(conn, head)
        .await?
        .into_iter()
        .map(Blocker::Consent)
        .collect();
    if !approve_late && is_late(conn, head, now).await? {
        out.push(Blocker::LateApproval);
    }
    if crate::patients::allergies::alert(conn, head.patient_id).await?
        == crate::patients::allergies::Alert::NotAsked
    {
        out.push(Blocker::AllergyNotAsked);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinalizeOutcome {
    Finalized,
    NotDraft,
    Blocked(Vec<Blocker>),
}

/// Finalizes the draft. `actor` is `None` for the automatic run at 23:59 WIB, which can
/// never approve a late correction. `approve_late` is the facility head's explicit
/// confirmation (D-049).
pub async fn finalize(
    conn: &mut PgConnection,
    actor: Option<&User>,
    client: &ClientInfo,
    head: &VisitHead,
    approve_late: bool,
    now: OffsetDateTime,
) -> anyhow::Result<FinalizeOutcome> {
    if actor.is_some_and(|a| !a.is_admin()) {
        return Ok(FinalizeOutcome::NotDraft);
    }
    // Serialises finalizing the same draft.
    let status = sqlx::query_scalar!(
        r#"SELECT status AS "s: VisitStatus" FROM visit_revision WHERE id = $1 FOR UPDATE"#,
        head.revision_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if status != VisitStatus::Draft {
        return Ok(FinalizeOutcome::NotDraft);
    }
    let approve = approve_late && actor.is_some();
    let blocked = blockers(conn, head, approve, now).await?;
    if !blocked.is_empty() {
        return Ok(FinalizeOutcome::Blocked(blocked));
    }
    let late = is_late(conn, head, now).await?;
    let actor_id = actor.map(|a| a.id);
    sqlx::query!(
        r#"UPDATE visit_revision SET status = 'finalized', finalized_at = $2,
               finalized_by = $3::bigint, is_late_correction = $4::boolean,
               correction_approved_by = CASE WHEN $4::boolean THEN $3::bigint END,
               correction_approved_at = CASE WHEN $4::boolean THEN $2::timestamptz END,
               updated_at = $2, updated_by = coalesce($3::bigint, updated_by)
           WHERE id = $1"#,
        head.revision_id,
        now,
        actor_id,
        late
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE visit SET current_revision_id = $2 WHERE id = $1",
        head.id,
        head.revision_id
    )
    .execute(&mut *conn)
    .await?;
    let mut base = client.stamp(AuditEntry::new(AuditAction::Finalize));
    base.user_id = actor_id;
    base.patient_id = Some(head.patient_id);
    if head.revision_no == 1 {
        // The queue entry is done once its visit is locked (flow 4.2 step 4).
        if let Some(q) = head.queue_entry_id {
            let n = sqlx::query!(
                r#"UPDATE queue_entry SET status = 'done', finished_at = $2
                   WHERE id = $1 AND status = 'in_treatment'"#,
                q,
                now
            )
            .execute(&mut *conn)
            .await?
            .rows_affected();
            if n > 0 {
                let mut e = base.clone().entity("queue_entry", Some(q));
                e.action = AuditAction::Update;
                e.changed_fields = Some(vec!["status".to_owned()]);
                audit::record(conn, &e).await?;
            }
        }
        outbox::record(conn, OutboxEvent::VisitFinalized, head.id).await?;
    } else {
        outbox::record(conn, OutboxEvent::VisitAmended, head.id).await?;
    }
    let mut e = base
        .clone()
        .entity("visit_revision", Some(head.revision_id));
    if head.revision_no > 1 {
        e.action = AuditAction::Amend;
    }
    audit::record(conn, &e).await?;
    if late {
        let mut e = base.entity("visit_revision", Some(head.revision_id));
        e.action = AuditAction::ApproveCorrection;
        audit::record(conn, &e).await?;
    }
    Ok(FinalizeOutcome::Finalized)
}

/// The automatic run (D-038, D-080): every draft opened at or before `cutoff` (the
/// scheduled 23:59 WIB) that passes the checks is finalized at `now`, each in its own
/// transaction; blocked drafts stay open. Returns (finalized, blocked).
pub async fn auto_finalize(
    pool: &PgPool,
    cutoff: OffsetDateTime,
    now: OffsetDateTime,
) -> anyhow::Result<(u64, u64)> {
    let visits = sqlx::query_scalar!(
        r#"SELECT visit_id FROM visit_revision WHERE status = 'draft' AND created_at <= $1
           ORDER BY id"#,
        cutoff
    )
    .fetch_all(pool)
    .await?;
    let (mut done, mut blocked) = (0, 0);
    for visit_id in visits {
        let mut tx = pool.begin().await?;
        let Some(head) = super::head(&mut tx, visit_id).await? else {
            continue;
        };
        if !head.is_draft() {
            continue;
        }
        match finalize(&mut tx, None, &ClientInfo::default(), &head, false, now).await? {
            FinalizeOutcome::Finalized => {
                tx.commit().await?;
                done += 1;
            }
            FinalizeOutcome::Blocked(_) => {
                tx.rollback().await?;
                blocked += 1;
            }
            FinalizeOutcome::NotDraft => tx.rollback().await?,
        }
    }
    Ok((done, blocked))
}

/// A draft the automatic run left open, for the Admin dashboard.
pub struct Attention {
    pub visit_id: i64,
    pub visit_no: i64,
    pub patient_no: String,
    pub name: String,
    pub blockers: Vec<Blocker>,
}

/// Drafts older than the last automatic run (they were blocked).
pub async fn needs_attention(
    conn: &mut PgConnection,
    last_run: OffsetDateTime,
    now: OffsetDateTime,
) -> anyhow::Result<Vec<Attention>> {
    let rows = sqlx::query!(
        r#"SELECT r.visit_id, v.visit_no, p.patient_no, pv.full_name
           FROM visit_revision r JOIN visit v ON v.id = r.visit_id
           JOIN patient p ON p.id = v.patient_id
           JOIN patient_version pv ON pv.id = p.current_version_id
           WHERE r.status = 'draft' AND r.created_at <= $1
           ORDER BY r.created_at"#,
        last_run
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut out = vec![];
    for r in rows {
        let Some(head) = super::head(conn, r.visit_id).await? else {
            continue;
        };
        out.push(Attention {
            visit_id: r.visit_id,
            visit_no: r.visit_no,
            patient_no: r.patient_no,
            name: r.full_name,
            blockers: blockers(conn, &head, false, now).await?,
        });
    }
    Ok(out)
}

// --- Amendments (MR-16, D-047, D-049, D-084) ----------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AmendOutcome {
    /// The new draft revision's id.
    Started(i64),
    /// The visit already has a draft (the first record or an amendment).
    HasDraft,
    InvalidReason,
    NotFound,
}

/// Copies every clinical row of revision `from` into the draft `to`.
async fn copy_children(conn: &mut PgConnection, from: i64, to: i64) -> anyhow::Result<()> {
    sqlx::query!(
        r#"INSERT INTO anamnesis (revision_id, complaint, since_when, cause, frequency,
                                  systemic_disease_history, complaint_status, allergy_confirmed,
                                  allergy_confirmed_at)
           SELECT $2, complaint, since_when, cause, frequency, systemic_disease_history,
                  complaint_status, allergy_confirmed, allergy_confirmed_at
           FROM anamnesis WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO anamnesis_tooth (revision_id, tooth_fdi)
           SELECT $2, tooth_fdi FROM anamnesis_tooth WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO extraoral_exam (revision_id, facial_asymmetry, facial_swelling,
                                       skin_colour, temperature, lymph_node_swelling)
           SELECT $2, facial_asymmetry, facial_swelling, skin_colour, temperature,
                  lymph_node_swelling
           FROM extraoral_exam WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO intraoral_exam (revision_id, gingiva, tongue, palate, pharynx,
                                       last_scaling_date)
           SELECT $2, gingiva, tongue, palate, pharynx, last_scaling_date
           FROM intraoral_exam WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO ohis_score (revision_id, debris_16b, debris_11la, debris_26b, debris_36l,
                                   debris_31la, debris_46l, calculus_16b, calculus_11la,
                                   calculus_26b, calculus_36l, calculus_31la, calculus_46l,
                                   di, ci, ohis, category)
           SELECT $2, debris_16b, debris_11la, debris_26b, debris_36l, debris_31la, debris_46l,
                  calculus_16b, calculus_11la, calculus_26b, calculus_36l, calculus_31la,
                  calculus_46l, di, ci, ohis, category
           FROM ohis_score WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO odontogram_tooth (revision_id, tooth_fdi, has_caries, has_calculus, arrow)
           SELECT $2, tooth_fdi, has_caries, has_calculus, arrow
           FROM odontogram_tooth WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO odontogram_entry (revision_id, tooth_fdi, seq, surfaces, condition_code,
                                         note)
           SELECT $2, tooth_fdi, seq, surfaces, condition_code, note
           FROM odontogram_entry WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO visit_diagnosis (revision_id, seq, icd10_code, legacy_text, is_primary,
                                        note)
           SELECT $2, seq, icd10_code, legacy_text, is_primary, note
           FROM visit_diagnosis WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO visit_diagnosis_tooth (diagnosis_id, tooth_fdi, surfaces)
           SELECT n.id, t.tooth_fdi, t.surfaces
           FROM visit_diagnosis o
           JOIN visit_diagnosis_tooth t ON t.diagnosis_id = o.id
           JOIN visit_diagnosis n ON n.revision_id = $2 AND n.seq = o.seq
           WHERE o.revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    let new_consent = sqlx::query_scalar!(
        r#"INSERT INTO consent (revision_id, procedure_text, info_items, required_because,
                                signer_name, signer_age, signer_address, signer_relationship,
                                bpjs_not_covered, bpjs_not_covered_reason, witness_names,
                                decision, signed_on_paper_at, scan_attachment_id)
           SELECT $2, procedure_text, info_items, required_because, signer_name, signer_age,
                  signer_address, signer_relationship, bpjs_not_covered,
                  bpjs_not_covered_reason, witness_names, decision, signed_on_paper_at,
                  scan_attachment_id
           FROM consent WHERE revision_id = $1
           RETURNING id"#,
        from,
        to
    )
    .fetch_optional(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO visit_procedure (revision_id, seq, icd9cm_code, legacy_text, price_item_id,
                                        quantity, note, aftercare_instructions, consent_id)
           SELECT $2, seq, icd9cm_code, legacy_text, price_item_id, quantity, note,
                  aftercare_instructions, CASE WHEN consent_id IS NOT NULL THEN $3::bigint END
           FROM visit_procedure WHERE revision_id = $1"#,
        from,
        to,
        new_consent
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO visit_procedure_tooth (procedure_id, tooth_fdi, surfaces)
           SELECT n.id, t.tooth_fdi, t.surfaces
           FROM visit_procedure o
           JOIN visit_procedure_tooth t ON t.procedure_id = o.id
           JOIN visit_procedure n ON n.revision_id = $2 AND n.seq = o.seq
           WHERE o.revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO prescription (revision_id, dispensing)
           SELECT $2, dispensing FROM prescription WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"INSERT INTO prescription_item (revision_id, line_no, drug_id, drug_name, strength,
                                          dosage_form, quantity, quantity_unit, signa)
           SELECT $2, line_no, drug_id, drug_name, strength, dosage_form, quantity,
                  quantity_unit, signa
           FROM prescription_item WHERE revision_id = $1"#,
        from,
        to
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Starts an amendment of a finalized visit: a new draft revision with the reason and a
/// copy of the current revision's content (D-047).
pub async fn amend(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    visit_id: i64,
    reason: &str,
) -> anyhow::Result<AmendOutcome> {
    if !actor.is_admin() {
        return Ok(AmendOutcome::NotFound);
    }
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > MAX_REASON {
        return Ok(AmendOutcome::InvalidReason);
    }
    let Some(head) = super::head(conn, visit_id).await? else {
        return Ok(AmendOutcome::NotFound);
    };
    if head.is_draft() {
        return Ok(AmendOutcome::HasDraft);
    }
    let current = sqlx::query!(
        r#"SELECT r.id, r.revision_no, r.next_visit_plan, r.next_visit_date
           FROM visit v JOIN visit_revision r ON r.id = v.current_revision_id
           WHERE v.id = $1"#,
        visit_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let next_no = sqlx::query_scalar!(
        r#"SELECT max(revision_no) + 1 AS "n!" FROM visit_revision WHERE visit_id = $1"#,
        visit_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let Ok(rev) = sqlx::query_scalar!(
        r#"INSERT INTO visit_revision (visit_id, revision_no, amendment_reason, next_visit_plan,
                                       next_visit_date, created_by, updated_by)
           VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id"#,
        visit_id,
        next_no,
        reason,
        current.next_visit_plan,
        current.next_visit_date,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await
    else {
        // The one-draft index: another amendment started at the same moment.
        return Ok(AmendOutcome::HasDraft);
    };
    copy_children(conn, current.id, rev).await?;
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Create))
        .entity("visit_revision", Some(rev));
    e.user_id = Some(actor.id);
    e.patient_id = Some(head.patient_id);
    e.changed_fields = Some(vec!["amendment_reason".to_owned()]);
    audit::record(conn, &e).await?;
    Ok(AmendOutcome::Started(rev))
}

// --- Revision history and diff (MR-16) --------------------------------------------------------

pub struct RevisionRow {
    pub id: i64,
    pub revision_no: i32,
    pub status: VisitStatus,
    pub amendment_reason: Option<String>,
    pub is_late_correction: bool,
    pub approved_by: Option<String>,
    pub approved_at: Option<OffsetDateTime>,
    pub created_at: OffsetDateTime,
    pub created_by: Option<String>,
    pub finalized_at: Option<OffsetDateTime>,
    pub finalized_by: Option<String>,
}

pub async fn revisions(conn: &mut PgConnection, visit_id: i64) -> anyhow::Result<Vec<RevisionRow>> {
    Ok(sqlx::query_as!(
        RevisionRow,
        r#"SELECT r.id, r.revision_no, r.status AS "status: VisitStatus", r.amendment_reason,
                  r.is_late_correction, a.display_name AS "approved_by?",
                  r.correction_approved_at AS approved_at, r.created_at,
                  c.display_name AS "created_by?", r.finalized_at,
                  f.display_name AS "finalized_by?"
           FROM visit_revision r
           LEFT JOIN app_user a ON a.id = r.correction_approved_by
           LEFT JOIN app_user c ON c.id = r.created_by
           LEFT JOIN app_user f ON f.id = r.finalized_by
           WHERE r.visit_id = $1 ORDER BY r.revision_no"#,
        visit_id
    )
    .fetch_all(conn)
    .await?)
}

/// One field of a revision as shown in the revision view and compared by the diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapField {
    /// Message id of the section (step).
    pub section: &'static str,
    /// Message id of the field label.
    pub label: &'static str,
    /// Which item of a list (a tooth, a code, a line number); empty for single fields.
    pub suffix: String,
    pub value: String,
    /// Message id to show instead of `value` (enumerations).
    pub value_msg: Option<&'static str>,
}

impl SnapField {
    fn key(&self) -> (&'static str, &'static str, &str) {
        (self.section, self.label, &self.suffix)
    }
}

struct Snap(Vec<SnapField>);

impl Snap {
    fn text(&mut self, section: &'static str, label: &'static str, suffix: String, value: String) {
        if !value.is_empty() {
            self.0.push(SnapField {
                section,
                label,
                suffix,
                value,
                value_msg: None,
            });
        }
    }

    fn msg(&mut self, section: &'static str, label: &'static str, msg: &'static str) {
        self.0.push(SnapField {
            section,
            label,
            suffix: String::new(),
            value: msg.to_owned(),
            value_msg: Some(msg),
        });
    }
}

fn iso(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// The full clinical content of a revision, field by field. Values are as stored (labels
/// of codes in the given language).
pub async fn snapshot(
    conn: &mut PgConnection,
    revision_id: i64,
    locale: Locale,
) -> anyhow::Result<Vec<SnapField>> {
    let mut s = Snap(vec![]);
    let a = super::anamnesis(conn, revision_id).await?;
    let sec = "visit-step-anamnesis";
    s.text(sec, "ana-complaint", String::new(), a.complaint);
    s.text(sec, "ana-since-when", String::new(), a.since_when);
    s.text(sec, "ana-cause", String::new(), a.cause);
    s.text(sec, "ana-frequency", String::new(), a.frequency);
    s.text(
        sec,
        "ana-systemic",
        String::new(),
        a.systemic_disease_history,
    );
    if let Some(cs) = a.complaint_status {
        s.msg(
            sec,
            "ana-complaint-status",
            match cs {
                super::ComplaintStatus::New => "ana-status-new",
                super::ComplaintStatus::Old => "ana-status-old",
            },
        );
    }
    if a.allergy_confirmed {
        s.msg(sec, "ana-allergy-confirmed", "rev-yes");
    }
    s.text(
        sec,
        "ana-teeth",
        String::new(),
        a.teeth
            .iter()
            .map(i16::to_string)
            .collect::<Vec<_>>()
            .join(", "),
    );

    let e = super::extraoral(conn, revision_id).await?;
    let sec = "visit-step-extraoral";
    s.text(
        sec,
        "exo-facial-asymmetry",
        String::new(),
        e.facial_asymmetry,
    );
    s.text(sec, "exo-facial-swelling", String::new(), e.facial_swelling);
    s.text(sec, "exo-skin-colour", String::new(), e.skin_colour);
    s.text(sec, "exo-temperature", String::new(), e.temperature);
    s.text(
        sec,
        "exo-lymph-node-swelling",
        String::new(),
        e.lymph_node_swelling,
    );

    let sec = "visit-step-intraoral";
    if let Some(i) = super::intraoral(conn, revision_id).await? {
        s.text(sec, "ino-gingiva", String::new(), i.gingiva);
        s.text(sec, "ino-tongue", String::new(), i.tongue);
        s.text(sec, "ino-palate", String::new(), i.palate);
        s.text(sec, "ino-pharynx", String::new(), i.pharynx);
        s.text(
            sec,
            "ino-last-scaling",
            String::new(),
            i.last_scaling_date.map(iso).unwrap_or_default(),
        );
    }
    let scores = super::ohis::load(conn, revision_id).await?;
    for (i, (stem, _)) in super::ohis::INDEX.iter().enumerate() {
        if let (Some(d), Some(c)) = (scores.debris[i], scores.calculus[i]) {
            s.text(sec, "ohis-title", (*stem).to_owned(), format!("{d} / {c}"));
        }
    }
    if let Some(r) = scores.compute() {
        s.text(
            sec,
            "ohis-total",
            String::new(),
            super::ohis::hundredths_text(r.ohis, locale),
        );
    }

    let sec = "odo-chart";
    let states = super::odontogram::states(conn, &[revision_id]).await?;
    let mut teeth: Vec<_> = states.into_iter().map(|((_, t), st)| (t, st)).collect();
    teeth.sort_by_key(|(t, _)| *t);
    for (tooth, st) in teeth {
        let notation = super::odontogram::notation(&st.entries);
        s.0.push(SnapField {
            section: sec,
            label: "odo-tooth",
            suffix: tooth.to_string(),
            value: if notation.is_empty() {
                "–".to_owned()
            } else {
                notation
            },
            value_msg: None,
        });
        let flags = [
            ("odo-caries", st.has_caries),
            ("odo-calculus", st.has_calculus),
        ];
        for (label, flag) in flags {
            if let Some(f) = flag {
                s.0.push(SnapField {
                    section: sec,
                    label,
                    suffix: tooth.to_string(),
                    value: String::new(),
                    value_msg: Some(if f { "odo-yes" } else { "odo-no" }),
                });
            }
        }
        if let Some(a) = st.arrow {
            s.0.push(SnapField {
                section: sec,
                label: "odo-arrow",
                suffix: tooth.to_string(),
                value: String::new(),
                value_msg: Some(match a {
                    super::odontogram::Arrow::Left => "odo-arrow-left",
                    super::odontogram::Arrow::Right => "odo-arrow-right",
                    super::odontogram::Arrow::RotateLeft => "odo-arrow-rotate-left",
                    super::odontogram::Arrow::RotateRight => "odo-arrow-rotate-right",
                }),
            });
        }
    }

    let sec = "visit-step-diagnoses";
    for d in super::diagnoses::list(conn, revision_id).await? {
        let mut v = format!("{} {}", d.code.clone().unwrap_or_default(), d.label(locale));
        let teeth = super::teeth::picks_text(&d.teeth);
        if !teeth.is_empty() {
            v.push_str(&format!(" · {teeth}"));
        }
        if let Some(n) = &d.note {
            v.push_str(&format!(" · {n}"));
        }
        if d.is_primary {
            v.push_str(" ★");
        }
        s.text(sec, "dx-label", format!("#{}", d.seq), v.trim().to_owned());
    }

    let sec = "visit-step-consent";
    if let Some(c) = consent::load(conn, revision_id).await? {
        s.text(sec, "consent-procedure", String::new(), c.procedure_text);
        for i in &c.items {
            let mut v = i.content.clone();
            if i.given {
                v = format!("✓ {v}");
            }
            s.text(sec, consent::item_message_id(&i.item), String::new(), v);
        }
        s.text(sec, "consent-signer-name", String::new(), c.signer_name);
        s.text(sec, "consent-signer-age", String::new(), c.signer_age);
        s.text(
            sec,
            "consent-signer-address",
            String::new(),
            c.signer_address,
        );
        s.text(
            sec,
            "consent-signer-relationship",
            String::new(),
            c.signer_relationship,
        );
        if c.bpjs_not_covered {
            s.text(
                sec,
                "consent-bpjs-not-covered",
                String::new(),
                c.bpjs_not_covered_reason.unwrap_or_default(),
            );
        }
        s.text(
            sec,
            "consent-witnesses",
            String::new(),
            c.witness_names.unwrap_or_default(),
        );
        if let Some(d) = c.decision {
            s.msg(sec, "consent-decision", d.message_id());
        }
        if c.signed_on_paper_at.is_some() {
            s.msg(sec, "consent-signed", "rev-yes");
        }
    }

    let sec = "visit-step-procedures";
    for p in super::procedures::list(conn, revision_id).await? {
        let mut v = format!(
            "{} {}",
            p.code.clone().unwrap_or_default(),
            p.code_label(locale)
        );
        if let Some(n) = &p.item_name {
            v.push_str(&format!(" · {n}"));
        }
        let teeth = super::teeth::picks_text(&p.teeth);
        if !teeth.is_empty() {
            v.push_str(&format!(" · {teeth}"));
        }
        if p.quantity != 1 {
            v.push_str(&format!(" · ×{}", p.quantity));
        }
        if let Some(n) = &p.note {
            v.push_str(&format!(" · {n}"));
        }
        s.text(sec, "proc-code", format!("#{}", p.seq), v.trim().to_owned());
        s.text(
            sec,
            "proc-aftercare",
            format!("#{}", p.seq),
            p.aftercare.unwrap_or_default(),
        );
    }

    let sec = "visit-step-prescription";
    let rx = super::prescription::load(conn, revision_id).await?;
    if let Some(d) = rx.dispensing {
        s.msg(sec, "rx-dispensing", d.message_id());
    }
    for l in rx.lines {
        let unit = l.quantity_unit.map(|u| format!(" {u}")).unwrap_or_default();
        s.text(
            sec,
            "rx-line",
            format!("#{}", l.line_no),
            format!(
                "{} {} · {}{unit} · {}",
                l.drug_name, l.strength, l.quantity, l.signa
            ),
        );
        s.0.push(SnapField {
            section: sec,
            label: "rx-form",
            suffix: format!("#{}", l.line_no),
            value: String::new(),
            value_msg: Some(l.dosage_form.message_id()),
        });
    }

    let sec = "visit-step-finish";
    let p = plan(conn, revision_id).await?;
    s.text(sec, "plan-text", String::new(), p.next_visit_plan);
    s.text(
        sec,
        "plan-date",
        String::new(),
        p.next_visit_date.map(iso).unwrap_or_default(),
    );
    Ok(s.0)
}

/// A field that differs between two revisions.
pub struct Change {
    pub section: &'static str,
    pub label: &'static str,
    pub suffix: String,
    pub old: Option<SnapField>,
    pub new: Option<SnapField>,
}

/// The fields that changed from `old` to `new`, in the order of `new` then removed ones.
pub fn diff(old: &[SnapField], new: &[SnapField]) -> Vec<Change> {
    let mut out = vec![];
    for n in new {
        let o = old.iter().find(|o| o.key() == n.key());
        if o.map(|o| (&o.value, o.value_msg)) != Some((&n.value, n.value_msg)) {
            out.push(Change {
                section: n.section,
                label: n.label,
                suffix: n.suffix.clone(),
                old: o.cloned(),
                new: Some(n.clone()),
            });
        }
    }
    for o in old {
        if !new.iter().any(|n| n.key() == o.key()) {
            out.push(Change {
                section: o.section,
                label: o.label,
                suffix: o.suffix.clone(),
                old: Some(o.clone()),
                new: None,
            });
        }
    }
    out
}
