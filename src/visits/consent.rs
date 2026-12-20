//! Step 3.5: informed consent (MR-10; D-019, D-020, D-081). One consent per revision,
//! covering the procedures on the visit when it is marked signed on paper.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::diagnoses::Outcome;
use super::procedures::{self, audit_entry, touch};
use super::{SaveOutcome, VisitHead};
use crate::audit::{self, AuditAction};
use crate::auth::{ClientInfo, User};
use crate::i18n::Locale;
use crate::patients::identity::Insurance;

/// The 14 information items of the workbook form (D-019), in order. Each code has a
/// message id `consent-item-<code with dashes>`.
pub const INFO_ITEMS: [&str; 14] = [
    "diagnosis",
    "basis",
    "indication",
    "purpose",
    "alternatives",
    "risk",
    "complications",
    "prognosis",
    "side_effects",
    "refusal_consequences",
    "refusal_responsibility",
    "plan",
    "education",
    "other",
];

pub const MAX_ITEM: usize = 1000;

pub fn item_message_id(code: &str) -> &'static str {
    match code {
        "diagnosis" => "consent-item-diagnosis",
        "basis" => "consent-item-basis",
        "indication" => "consent-item-indication",
        "purpose" => "consent-item-purpose",
        "alternatives" => "consent-item-alternatives",
        "risk" => "consent-item-risk",
        "complications" => "consent-item-complications",
        "prognosis" => "consent-item-prognosis",
        "side_effects" => "consent-item-side-effects",
        "refusal_consequences" => "consent-item-refusal-consequences",
        "refusal_responsibility" => "consent-item-refusal-responsibility",
        "plan" => "consent-item-plan",
        "education" => "consent-item-education",
        _ => "consent-item-other",
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InfoItem {
    pub item: String,
    pub content: String,
    pub given: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "consent_reason", rename_all = "snake_case")]
pub enum Reason {
    FlaggedProcedure,
    BpjsSelfPay,
    DentistChoice,
}

impl Reason {
    pub fn message_id(self) -> &'static str {
        match self {
            Reason::FlaggedProcedure => "consent-reason-flagged",
            Reason::BpjsSelfPay => "consent-reason-bpjs-self-pay",
            Reason::DentistChoice => "consent-reason-dentist",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "consent_decision", rename_all = "snake_case")]
pub enum Decision {
    Agreed,
    Refused,
}

impl Decision {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "agreed" => Some(Decision::Agreed),
            "refused" => Some(Decision::Refused),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Decision::Agreed => "agreed",
            Decision::Refused => "refused",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Decision::Agreed => "consent-decision-agreed",
            Decision::Refused => "consent-decision-refused",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    pub id: i64,
    pub procedure_text: String,
    pub items: Vec<InfoItem>,
    pub required_because: Reason,
    pub signer_name: String,
    pub signer_age: String,
    pub signer_address: String,
    pub signer_relationship: String,
    pub bpjs_not_covered: bool,
    pub bpjs_not_covered_reason: Option<String>,
    pub witness_names: Option<String>,
    pub decision: Option<Decision>,
    pub signed_on_paper_at: Option<OffsetDateTime>,
    pub scan_attachment_id: Option<i64>,
}

/// The 14 items in order, whatever was stored.
fn normalize_items(stored: Vec<InfoItem>) -> Vec<InfoItem> {
    INFO_ITEMS
        .iter()
        .map(|code| {
            stored
                .iter()
                .find(|i| i.item == *code)
                .cloned()
                .unwrap_or(InfoItem {
                    item: (*code).to_owned(),
                    content: String::new(),
                    given: false,
                })
        })
        .collect()
}

pub async fn load(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Option<Consent>> {
    let Some(r) = sqlx::query!(
        r#"SELECT id, procedure_text, info_items, required_because AS "rb: Reason", signer_name,
                  signer_age, signer_address, signer_relationship, bpjs_not_covered,
                  bpjs_not_covered_reason, witness_names, decision AS "decision: Decision",
                  signed_on_paper_at, scan_attachment_id
           FROM consent WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };
    let items: Vec<InfoItem> = serde_json::from_value(r.info_items).unwrap_or_default();
    Ok(Some(Consent {
        id: r.id,
        procedure_text: r.procedure_text,
        items: normalize_items(items),
        required_because: r.rb,
        signer_name: r.signer_name,
        signer_age: r.signer_age,
        signer_address: r.signer_address,
        signer_relationship: r.signer_relationship,
        bpjs_not_covered: r.bpjs_not_covered,
        bpjs_not_covered_reason: r.bpjs_not_covered_reason,
        witness_names: r.witness_names,
        decision: r.decision,
        signed_on_paper_at: r.signed_on_paper_at,
        scan_attachment_id: r.scan_attachment_id,
    }))
}

/// Why written consent is required for this visit, if it is (D-019, SR-14).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requirement {
    /// Procedures whose catalogue item requires written consent: (id, name).
    pub flagged: Vec<(i64, String)>,
    /// A BPJS visit with a self-pay line on its invoice.
    pub bpjs_self_pay: bool,
}

impl Requirement {
    pub fn required(&self) -> bool {
        !self.flagged.is_empty() || self.bpjs_self_pay
    }

    pub fn reason(&self) -> Reason {
        if !self.flagged.is_empty() {
            Reason::FlaggedProcedure
        } else if self.bpjs_self_pay {
            Reason::BpjsSelfPay
        } else {
            Reason::DentistChoice
        }
    }
}

pub async fn requirement(conn: &mut PgConnection, head: &VisitHead) -> anyhow::Result<Requirement> {
    let flagged = procedures::list(conn, head.revision_id)
        .await?
        .into_iter()
        .filter(|p| p.requires_consent)
        .map(|p| (p.id, p.display_name().to_owned()))
        .collect();
    let bpjs_self_pay = head.insurance == Insurance::Bpjs
        && sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT FROM invoice_line l JOIN invoice i ON i.id = l.invoice_id
                   WHERE i.visit_id = $1 AND i.status <> 'void' AND l.coverage = 'self_pay'
               ) AS "e!""#,
            head.id
        )
        .fetch_one(&mut *conn)
        .await?;
    Ok(Requirement {
        flagged,
        bpjs_self_pay,
    })
}

/// What the form sends.
#[derive(Debug, Clone, Default)]
pub struct ConsentForm {
    pub procedure_text: String,
    /// (code, content, given) for the 14 items.
    pub items: Vec<InfoItem>,
    pub signer_name: String,
    pub signer_age: String,
    pub signer_address: String,
    pub signer_relationship: String,
    pub bpjs_not_covered: bool,
    pub bpjs_not_covered_reason: String,
    pub witness_names: String,
    pub decision: Option<Decision>,
    pub scan_attachment_id: Option<i64>,
}

fn too_long(errors: &mut Vec<(&'static str, &'static str)>, f: &'static str, v: &str, max: usize) {
    if v.chars().count() > max {
        errors.push((f, "visit-error-too-long"));
    }
}

fn opt(s: &str) -> Option<String> {
    Some(s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Pre-fill for a consent not saved yet: procedures and the diagnoses (D-081).
pub async fn prefill(
    conn: &mut PgConnection,
    head: &VisitHead,
    locale: Locale,
) -> anyhow::Result<ConsentForm> {
    let procs = procedures::list(conn, head.revision_id).await?;
    let procedure_text = procs
        .iter()
        .map(|p| {
            let teeth = super::teeth::picks_text(&p.teeth);
            if teeth.is_empty() {
                p.display_name().to_owned()
            } else {
                format!("{} ({teeth})", p.display_name())
            }
        })
        .collect::<Vec<_>>()
        .join("; ");
    let dx = super::diagnoses::list(conn, head.revision_id)
        .await?
        .iter()
        .map(|d| {
            let code = d.code.clone().unwrap_or_default();
            format!("{code} {}", d.label(locale)).trim().to_owned()
        })
        .collect::<Vec<_>>()
        .join("; ");
    // The aftercare of the visit's procedures is the education given (each text once).
    let mut education: Vec<&str> = vec![];
    for a in procs.iter().filter_map(|p| p.aftercare.as_deref()) {
        let a = a.trim();
        if !a.is_empty() && !education.contains(&a) {
            education.push(a);
        }
    }
    let education: String = education.join("\n").chars().take(MAX_ITEM).collect();
    let items = INFO_ITEMS
        .iter()
        .map(|code| InfoItem {
            item: (*code).to_owned(),
            content: match *code {
                "diagnosis" => dx.chars().take(MAX_ITEM).collect(),
                "education" => education.clone(),
                _ => String::new(),
            },
            given: false,
        })
        .collect();
    let patient = sqlx::query!(
        r#"SELECT v.full_name, v.dob FROM patient p
           JOIN patient_version v ON v.id = p.current_version_id WHERE p.id = $1"#,
        head.patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let today = crate::patients::identity::today_wib();
    let signer_age = patient
        .dob
        .map(|dob| crate::patients::identity::age_at(dob, today).0.to_string())
        .unwrap_or_default();
    Ok(ConsentForm {
        procedure_text: procedure_text.chars().take(2000).collect(),
        items,
        signer_name: patient.full_name,
        signer_age,
        signer_address: crate::documents::patient_address(conn, head.patient_id)
            .await?
            .chars()
            .take(500)
            .collect(),
        signer_relationship: String::new(),
        ..ConsentForm::default()
    })
}

/// Saves the consent's text. A consent marked signed on paper cannot change until the
/// mark is removed (the paper would no longer match).
pub async fn save(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    f: &ConsentForm,
) -> anyhow::Result<SaveOutcome> {
    if !head.is_draft() {
        return Ok(SaveOutcome::Finalized);
    }
    let mut errors = vec![];
    too_long(&mut errors, "procedure_text", &f.procedure_text, 2000);
    for i in &f.items {
        if !INFO_ITEMS.contains(&i.item.as_str()) {
            errors.push(("items", "consent-error-item"));
        }
        too_long(&mut errors, "items", &i.content, MAX_ITEM);
    }
    too_long(&mut errors, "signer_name", &f.signer_name, 200);
    too_long(&mut errors, "signer_age", &f.signer_age, 20);
    too_long(&mut errors, "signer_address", &f.signer_address, 500);
    too_long(
        &mut errors,
        "signer_relationship",
        &f.signer_relationship,
        100,
    );
    too_long(
        &mut errors,
        "bpjs_not_covered_reason",
        &f.bpjs_not_covered_reason,
        500,
    );
    too_long(&mut errors, "witness_names", &f.witness_names, 300);
    if f.bpjs_not_covered && f.bpjs_not_covered_reason.trim().is_empty() {
        errors.push(("bpjs_not_covered_reason", "consent-error-bpjs-reason"));
    }
    if let Some(att) = f.scan_attachment_id {
        let ok = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT FROM attachment WHERE id = $1 AND patient_id = $2
                              AND archived_at IS NULL) AS "e!""#,
            att,
            head.patient_id
        )
        .fetch_one(&mut *conn)
        .await?;
        if !ok {
            errors.push(("scan_attachment_id", "consent-error-scan"));
        }
    }
    errors.dedup();
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    let old = load(conn, head.revision_id).await?;
    if old.as_ref().is_some_and(|c| c.signed_on_paper_at.is_some()) {
        return Ok(SaveOutcome::Invalid(vec![(
            "signed",
            "consent-error-signed",
        )]));
    }
    let items = normalize_items(f.items.clone());
    let req = requirement(conn, head).await?;
    let new = Consent {
        id: old.as_ref().map_or(0, |c| c.id),
        procedure_text: f.procedure_text.trim().to_owned(),
        items,
        required_because: req.reason(),
        signer_name: f.signer_name.trim().to_owned(),
        signer_age: f.signer_age.trim().to_owned(),
        signer_address: f.signer_address.trim().to_owned(),
        signer_relationship: f.signer_relationship.trim().to_owned(),
        bpjs_not_covered: f.bpjs_not_covered,
        bpjs_not_covered_reason: if f.bpjs_not_covered {
            opt(&f.bpjs_not_covered_reason)
        } else {
            None
        },
        witness_names: opt(&f.witness_names),
        decision: f.decision,
        signed_on_paper_at: None,
        scan_attachment_id: f.scan_attachment_id,
    };
    let changed: Vec<&str> = match &old {
        None => vec!["consent"],
        Some(o) => [
            ("procedure_text", o.procedure_text != new.procedure_text),
            ("info_items", o.items != new.items),
            (
                "required_because",
                o.required_because != new.required_because,
            ),
            ("signer_name", o.signer_name != new.signer_name),
            ("signer_age", o.signer_age != new.signer_age),
            ("signer_address", o.signer_address != new.signer_address),
            (
                "signer_relationship",
                o.signer_relationship != new.signer_relationship,
            ),
            (
                "bpjs_not_covered",
                o.bpjs_not_covered != new.bpjs_not_covered,
            ),
            (
                "bpjs_not_covered_reason",
                o.bpjs_not_covered_reason != new.bpjs_not_covered_reason,
            ),
            ("witness_names", o.witness_names != new.witness_names),
            ("decision", o.decision != new.decision),
            (
                "scan_attachment_id",
                o.scan_attachment_id != new.scan_attachment_id,
            ),
        ]
        .into_iter()
        .filter(|(_, c)| *c)
        .map(|(n, _)| n)
        .collect(),
    };
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    let id = sqlx::query_scalar!(
        r#"INSERT INTO consent (revision_id, procedure_text, info_items, required_because,
                                signer_name, signer_age, signer_address, signer_relationship,
                                bpjs_not_covered, bpjs_not_covered_reason, witness_names,
                                decision, scan_attachment_id)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
           ON CONFLICT (revision_id) DO UPDATE SET procedure_text = EXCLUDED.procedure_text,
               info_items = EXCLUDED.info_items, required_because = EXCLUDED.required_because,
               signer_name = EXCLUDED.signer_name, signer_age = EXCLUDED.signer_age,
               signer_address = EXCLUDED.signer_address,
               signer_relationship = EXCLUDED.signer_relationship,
               bpjs_not_covered = EXCLUDED.bpjs_not_covered,
               bpjs_not_covered_reason = EXCLUDED.bpjs_not_covered_reason,
               witness_names = EXCLUDED.witness_names, decision = EXCLUDED.decision,
               scan_attachment_id = EXCLUDED.scan_attachment_id
           RETURNING id"#,
        head.revision_id,
        new.procedure_text,
        serde_json::to_value(&new.items)?,
        new.required_because as Reason,
        new.signer_name,
        new.signer_age,
        new.signer_address,
        new.signer_relationship,
        new.bpjs_not_covered,
        new.bpjs_not_covered_reason,
        new.witness_names,
        new.decision as Option<Decision>,
        new.scan_attachment_id
    )
    .fetch_one(&mut *conn)
    .await?;
    touch(conn, head, actor).await?;
    let action = if old.is_none() {
        AuditAction::Create
    } else {
        AuditAction::Update
    };
    audit::record(
        conn,
        &audit_entry(actor, client, head, action, "consent", id, &changed),
    )
    .await?;
    crate::documents::void_if_changed(
        conn,
        actor,
        client,
        head,
        crate::documents::DocType::Consent,
    )
    .await?;
    Ok(SaveOutcome::Saved)
}

/// Marks the consent signed on paper (linking every current procedure to it) or removes
/// the mark (D-020, D-081).
pub async fn set_signed(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    signed: bool,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let Some(c) = load(conn, head.revision_id).await? else {
        return Ok(Outcome::Invalid("consent-error-none"));
    };
    if signed && c.decision.is_none() {
        return Ok(Outcome::Invalid("consent-error-decision"));
    }
    if signed {
        let req = requirement(conn, head).await?;
        sqlx::query!(
            r#"UPDATE consent SET signed_on_paper_at = now(), required_because = $2
               WHERE id = $1"#,
            c.id,
            req.reason() as Reason
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "UPDATE visit_procedure SET consent_id = $2 WHERE revision_id = $1",
            head.revision_id,
            c.id
        )
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query!(
            "UPDATE consent SET signed_on_paper_at = NULL WHERE id = $1",
            c.id
        )
        .execute(&mut *conn)
        .await?;
        sqlx::query!(
            "UPDATE visit_procedure SET consent_id = NULL WHERE revision_id = $1",
            head.revision_id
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
            AuditAction::Update,
            "consent",
            c.id,
            &["signed_on_paper_at"],
        ),
    )
    .await?;
    Ok(Outcome::Done)
}

/// Links the scan of the signed form. Allowed while the consent is marked signed: the
/// scan is the evidence of the signature, not part of the text that was signed.
pub async fn set_scan(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    attachment_id: i64,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let Some(c) = load(conn, head.revision_id).await? else {
        return Ok(Outcome::Invalid("consent-error-none"));
    };
    sqlx::query!(
        "UPDATE consent SET scan_attachment_id = $2 WHERE id = $1",
        c.id,
        attachment_id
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
            "consent",
            c.id,
            &["scan_attachment_id"],
        ),
    )
    .await?;
    Ok(Outcome::Done)
}

/// Why the consent rules block finalizing (D-080, D-081, SR-14); empty when they do not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    /// Flagged procedures not covered by an agreed, signed consent: their names.
    FlaggedNotCovered(Vec<String>),
    /// The consent records a refusal while flagged procedures remain.
    Refused,
    /// A BPJS visit with a self-pay line has no agreed, signed consent.
    SelfPayNotSigned,
}

pub async fn problems(conn: &mut PgConnection, head: &VisitHead) -> anyhow::Result<Vec<Problem>> {
    let req = requirement(conn, head).await?;
    if !req.required() {
        return Ok(vec![]);
    }
    let consent = load(conn, head.revision_id).await?;
    let signed_agreed = consent
        .as_ref()
        .is_some_and(|c| c.signed_on_paper_at.is_some() && c.decision == Some(Decision::Agreed));
    let refused = consent
        .as_ref()
        .is_some_and(|c| c.decision == Some(Decision::Refused));
    let mut out = vec![];
    if !req.flagged.is_empty() {
        if refused {
            out.push(Problem::Refused);
        } else {
            let covered: Vec<i64> = if signed_agreed {
                let cid = consent.as_ref().map_or(0, |c| c.id);
                procedures::list(conn, head.revision_id)
                    .await?
                    .into_iter()
                    .filter(|p| p.consent_id == Some(cid))
                    .map(|p| p.id)
                    .collect()
            } else {
                vec![]
            };
            let missing: Vec<String> = req
                .flagged
                .iter()
                .filter(|(id, _)| !covered.contains(id))
                .map(|(_, n)| n.clone())
                .collect();
            if !missing.is_empty() {
                out.push(Problem::FlaggedNotCovered(missing));
            }
        }
    }
    if req.bpjs_self_pay && !signed_agreed {
        out.push(Problem::SelfPayNotSigned);
    }
    Ok(out)
}
