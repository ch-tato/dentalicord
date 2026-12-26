//! Visit editor, steps 3.1–3.4 (MR-01–09, ODO-01–05; D-038, D-075–D-077). Admin only.

use std::collections::BTreeMap;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Form, Json};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::attachments::{self as att_web, AttachmentList};
use super::guard::{Ctx, see_other};
use super::patients::date_text;
use super::{AppState, Layout, Result, error_page_tr, local_date, render};
use crate::i18n::{Locale, Tr};
use crate::icd::{self, CodeRow};
use crate::patients::allergies::{self, Alert};
use crate::patients::identity::{Insurance, Pronoun, parse_iso_date, today_wib};
use crate::refdata::CodeSet;
use crate::visits::odontogram::{self as odo, ChartTooth, SaveTooth, ToothState};
use crate::visits::teeth::{self, Pick};
use crate::visits::{
    self, Anamnesis, ComplaintStatus, Extraoral, Intraoral, OpenOutcome, SaveOutcome, Source,
    VisitHead, consent, diagnoses, ohis,
};

/// The steps shown as tabs, in order (D-038, D-084).
pub const STEPS: [(&str, &str); 10] = [
    ("anamnesis", "visit-step-anamnesis"),
    ("extraoral", "visit-step-extraoral"),
    ("intraoral", "visit-step-intraoral"),
    ("attachments", "visit-step-attachments"),
    ("diagnoses", "visit-step-diagnoses"),
    ("consent", "visit-step-consent"),
    ("procedures", "visit-step-procedures"),
    ("prescription", "visit-step-prescription"),
    ("fee", "visit-step-fee"),
    ("finish", "visit-step-finish"),
];

/// Header and tabs of every step page.
pub struct Shell {
    pub visit_id: i64,
    pub visit_no: i64,
    pub patient_id: i64,
    pub patient_no: String,
    pub name: String,
    pub date: String,
    pub insurance: Insurance,
    pub status_id: &'static str,
    pub editable: bool,
    pub step: &'static str,
    /// The page a document void returns to: the step, or `revisions`.
    pub back: &'static str,
    pub steps: &'static [(&'static str, &'static str)],
    pub alert: Alert,
    pub alert_status: String,
    pub msg: String,
    pub msg_ok: bool,
    pub revision_no: i32,
    /// The reason of the amendment being edited (revision > 1, draft).
    pub amendment_reason: Option<String>,
    pub is_late_entry: bool,
    /// Real visit time of a late entry (D-042).
    pub visit_time: String,
    /// The visit's printed documents (M5).
    pub docs: Vec<super::documents::DocRow>,
    /// Letterhead fields empty in Settings: documents would print without them (D-091).
    pub letterhead_missing: bool,
    /// Codes of the steps that hold something in this revision (marked on the tabs).
    pub filled: Vec<&'static str>,
    /// Codes of the steps that hold up finalizing (draft only): consent, or a refused
    /// procedure still on the list.
    pub needed: Vec<&'static str>,
    /// The step after this one, as (code, label id); none on the last step.
    pub next: Option<(&'static str, &'static str)>,
}

impl Shell {
    /// A step label as (number, name): `3.2.2 Intra-oral`; the last step has no number.
    pub fn step_parts(&self, label: &str) -> (String, String) {
        match label.split_once(' ') {
            Some((n, name)) if n.starts_with(|c: char| c.is_ascii_digit()) => {
                (n.to_owned(), name.to_owned())
            }
            _ => (String::new(), label.to_owned()),
        }
    }
}

/// The step where a consent problem is solved.
pub fn problem_step(p: &consent::Problem) -> &'static str {
    match p {
        consent::Problem::Refused => "procedures",
        consent::Problem::FlaggedNotCovered(_) | consent::Problem::SelfPayNotSigned => "consent",
    }
}

/// The step after `step` in [`STEPS`].
pub fn next_step(step: &str) -> Option<(&'static str, &'static str)> {
    let i = STEPS.iter().position(|(code, _)| *code == step)?;
    STEPS.get(i + 1).copied()
}

/// The steps of a revision that hold any record: a saved form, a chart entry or score,
/// a list line, an attachment or a non-void invoice.
async fn filled_steps(
    conn: &mut PgConnection,
    head: &VisitHead,
) -> anyhow::Result<Vec<&'static str>> {
    let r = sqlx::query!(
        r#"SELECT
             EXISTS (SELECT 1 FROM anamnesis WHERE revision_id = $1) AS "anamnesis!",
             EXISTS (SELECT 1 FROM extraoral_exam WHERE revision_id = $1) AS "extraoral!",
             (EXISTS (SELECT 1 FROM intraoral_exam WHERE revision_id = $1)
              OR EXISTS (SELECT 1 FROM odontogram_tooth WHERE revision_id = $1)
              OR EXISTS (SELECT 1 FROM ohis_score WHERE revision_id = $1)) AS "intraoral!",
             EXISTS (SELECT 1 FROM attachment WHERE visit_id = $2
                     AND archived_at IS NULL) AS "attachments!",
             EXISTS (SELECT 1 FROM visit_diagnosis WHERE revision_id = $1) AS "diagnoses!",
             EXISTS (SELECT 1 FROM consent WHERE revision_id = $1) AS "consent!",
             EXISTS (SELECT 1 FROM visit_procedure WHERE revision_id = $1) AS "procedures!",
             EXISTS (SELECT 1 FROM prescription_item WHERE revision_id = $1) AS "prescription!",
             EXISTS (SELECT 1 FROM invoice WHERE visit_id = $2
                     AND status <> 'void') AS "fee!""#,
        head.revision_id,
        head.id
    )
    .fetch_one(conn)
    .await?;
    let flags = [
        ("anamnesis", r.anamnesis),
        ("extraoral", r.extraoral),
        ("intraoral", r.intraoral),
        ("attachments", r.attachments),
        ("diagnoses", r.diagnoses),
        ("consent", r.consent),
        ("procedures", r.procedures),
        ("prescription", r.prescription),
        ("fee", r.fee),
    ];
    Ok(flags
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(code, _)| code)
        .collect())
}

pub async fn patient_name(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<(String, String)> {
    let r = sqlx::query!(
        r#"SELECT p.patient_no, v.full_name, v.pronoun AS "pronoun: Pronoun"
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE p.id = $1"#,
        patient_id
    )
    .fetch_one(conn)
    .await?;
    let name = match r.pronoun {
        Some(p) => format!("{} {}", p.code(), r.full_name),
        None => r.full_name,
    };
    Ok((r.patient_no, name))
}

/// Message ids a redirect may carry as `?err=` (outcomes of M4 actions).
pub const ERROR_IDS: &[&str] = &[
    "visit-error-too-long",
    "visit-error-teeth",
    "visit-error-date",
    "proc-error-code",
    "proc-error-item",
    "proc-error-quantity",
    "proc-error-too-many",
    "consent-error-none",
    "consent-error-decision",
    "consent-error-signed",
    "rx-error-drug",
    "rx-error-name",
    "rx-error-form",
    "rx-error-quantity",
    "rx-error-signa",
    "rx-error-too-many",
    "rx-error-dispensing",
    "amend-error-reason",
    "amend-error-draft",
    "inv-error-issued",
    "inv-error-description",
    "inv-error-coverage",
    "inv-error-too-many",
    "inv-error-percent",
    "inv-error-discount",
    "inv-error-discount-too-large",
    "inv-error-empty",
    "inv-error-void",
    "inv-error-not-payable",
    "money-error-amount",
    "pay-error-method",
    "pay-error-date",
    "pay-error-void",
    "bill-error-reason",
    "doc-error-no-prescription",
    "doc-error-no-consent",
    "doc-error-summary-draft",
    "doc-error-nota-status",
    "doc-error-reason",
    "doc-error-void-nota",
    "doc-error-already-void",
    "sick-error-purpose",
    "sick-error-days",
    "sick-error-start",
    "error-not-found",
    "att-error-form",
    "att-refused-empty",
    "att-refused-too-large",
    "att-refused-type",
    "att-refused-unreadable",
    "att-refused-pixels",
];

/// The translated error for `?err=`, only for known ids.
pub fn error_text(tr: &Tr, code: Option<&str>) -> Option<String> {
    code.and_then(|c| ERROR_IDS.iter().find(|id| **id == c))
        .map(|id| tr.t(id))
}

fn message(tr: &Tr, code: Option<&str>) -> (String, bool) {
    match code {
        Some("saved") => (tr.t("visit-msg-saved"), true),
        Some("unchanged") => (tr.t("visit-msg-unchanged"), true),
        Some("opened") => (tr.t("visit-msg-opened"), true),
        Some("reopened") => (tr.t("visit-msg-reopened"), true),
        Some("finalized") => (tr.t("visit-msg-finalized"), false),
        Some("dx_added") => (tr.t("dx-msg-added"), true),
        Some("dx_removed") => (tr.t("dx-msg-removed"), true),
        Some("proc_added") => (tr.t("proc-msg-added"), true),
        Some("proc_removed") => (tr.t("proc-msg-removed"), true),
        Some("rx_added") => (tr.t("rx-msg-added"), true),
        Some("rx_removed") => (tr.t("rx-msg-removed"), true),
        Some("signed") => (tr.t("consent-msg-signed"), true),
        Some("unsigned") => (tr.t("consent-msg-unsigned"), true),
        Some("scan_saved") => (tr.t("consent-msg-scan"), true),
        Some("locked") => (tr.t("fin-msg-finalized"), true),
        Some("blocked") => (tr.t("fin-msg-blocked"), false),
        Some("amending") => (tr.t("amend-msg-started"), true),
        Some("inv_saved") => (tr.t("inv-msg-saved"), true),
        Some("inv_issued") => (tr.t("inv-msg-issued"), true),
        Some("inv_void") => (tr.t("inv-msg-void"), true),
        Some("paid") => (tr.t("pay-msg-recorded"), true),
        Some("pay_void") => (tr.t("pay-msg-void"), true),
        Some("doc_void") => (tr.t("doc-msg-void"), true),
        Some("allergy_saved") => (tr.t("pt-msg-allergy-saved"), true),
        Some("allergy_invalid") => (tr.t("pt-msg-allergy-invalid"), false),
        Some("allergy_active") => (tr.t("pt-msg-allergy-active"), false),
        _ => (String::new(), true),
    }
}

/// Loads the visit, audits the view (criterion M3-9) and builds the page shell.
pub(super) async fn shell(
    conn: &mut PgConnection,
    ctx: &Ctx,
    visit_id: i64,
    step: &'static str,
    msg: Option<&str>,
) -> anyhow::Result<Option<(VisitHead, Shell)>> {
    let Some(head) = visits::head(conn, visit_id).await? else {
        return Ok(None);
    };
    let (patient_no, name) = patient_name(conn, head.patient_id).await?;
    let alert = allergies::alert(conn, head.patient_id).await?;
    visits::record_view(conn, &ctx.user, &ctx.client, &head).await?;
    let tr = ctx.tr();
    let (msg, msg_ok) = message(&tr, msg);
    let extra = sqlx::query!(
        r#"SELECT v.is_late_entry, r.amendment_reason FROM visit v
           JOIN visit_revision r ON r.id = $2 WHERE v.id = $1"#,
        head.id,
        head.revision_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut needed: Vec<&'static str> = vec![];
    if head.is_draft() {
        for p in consent::problems(conn, &head).await? {
            let step = problem_step(&p);
            if !needed.contains(&step) {
                needed.push(step);
            }
        }
    }
    let shell = Shell {
        visit_id: head.id,
        visit_no: head.visit_no,
        patient_id: head.patient_id,
        patient_no,
        name,
        date: date_text(local_date(head.visit_at)),
        insurance: head.insurance,
        status_id: head.status.message_id(),
        editable: head.is_draft(),
        step,
        back: step,
        steps: &STEPS,
        alert_status: tr.t(alert.message_id()),
        alert,
        msg,
        msg_ok,
        revision_no: head.revision_no,
        amendment_reason: extra.amendment_reason.filter(|_| head.is_draft()),
        is_late_entry: extra.is_late_entry,
        visit_time: super::local_time_text(head.visit_at),
        docs: super::documents::for_visit(conn, &tr, head.id).await?,
        letterhead_missing: crate::settings::letterhead_missing(conn).await?,
        filled: filled_steps(conn, &head).await?,
        next: next_step(step),
        needed,
    };
    Ok(Some((head, shell)))
}

#[derive(Deserialize)]
pub struct MsgQuery {
    pub(super) msg: Option<String>,
    pub(super) err: Option<String>,
}

pub(super) fn not_found(ctx: &Ctx) -> Response {
    error_page_tr(StatusCode::NOT_FOUND, ctx.tr())
}

pub(super) fn step_url(id: i64, step: &str, msg: &str) -> String {
    format!("/visits/{id}/{step}?msg={msg}")
}

/// Where a step's save goes: the same step, or with "save and next" the next step.
/// A finalized visit always stays on the step.
pub(super) fn saved_url(id: i64, step: &str, code: &str, next: bool) -> String {
    match next_step(step) {
        Some((to, _)) if next && code != "finalized" => step_url(id, to, code),
        _ => step_url(id, step, code),
    }
}

pub(super) fn err_url(id: i64, step: &str, err: &str) -> String {
    format!("/visits/{id}/{step}?err={err}")
}

// --- Opening -----------------------------------------------------------------------------

fn opened_redirect(headers: &HeaderMap, ctx: &Ctx, out: OpenOutcome) -> Response {
    match out {
        OpenOutcome::Opened { visit_id, created } => see_other(
            headers,
            &step_url(
                visit_id,
                "anamnesis",
                if created { "opened" } else { "reopened" },
            ),
        ),
        OpenOutcome::Forbidden => error_page_tr(StatusCode::FORBIDDEN, ctx.tr()),
        OpenOutcome::NotFound | OpenOutcome::Archived => not_found(ctx),
        OpenOutcome::NeedsInsurance | OpenOutcome::BadLateTime => {
            error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())
        }
    }
}

/// Opens a visit for the queue entry just started (QUE "Start treatment", D-075).
pub async fn open_from_queue(
    conn: &mut PgConnection,
    ctx: &Ctx,
    entry_id: i64,
) -> anyhow::Result<OpenOutcome> {
    visits::open(conn, &ctx.user, &ctx.client, Source::Queue(entry_id)).await
}

#[derive(Deserialize)]
pub struct StartForm {
    #[serde(default)]
    insurance: String,
    /// "Late entry" ticked (D-042, D-084).
    #[serde(default)]
    late_entry: Option<String>,
    /// `yyyy-mm-ddThh:mm` in WIB.
    #[serde(default)]
    late_at: String,
}

/// Reads a `datetime-local` value as WIB.
fn parse_local_datetime(s: &str) -> Option<time::OffsetDateTime> {
    let (d, t) = s.trim().split_once('T')?;
    let date = parse_iso_date(d)?;
    let (h, m) = t.split_once(':')?;
    let m = m.get(..2)?;
    let time = time::Time::from_hms(h.parse().ok()?, m.parse().ok()?, 0).ok()?;
    Some(time::PrimitiveDateTime::new(date, time).assume_offset(crate::jobs::WIB))
}

/// `POST /patients/{id}/visits`: "Start visit" on the patient page.
pub async fn start_from_patient(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(patient_id): Path<i64>,
    Form(f): Form<StartForm>,
) -> Result {
    let late = if f.late_entry.is_some() {
        match parse_local_datetime(&f.late_at) {
            Some(t) => Some(t),
            None => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
        }
    } else {
        None
    };
    let mut tx = state.db.begin().await?;
    let out = visits::open(
        &mut tx,
        &ctx.user,
        &ctx.client,
        Source::Patient(patient_id, Insurance::parse(&f.insurance), late),
    )
    .await?;
    tx.commit().await?;
    Ok(opened_redirect(&headers, &ctx, out))
}

pub async fn open_existing(Path(id): Path<i64>, headers: HeaderMap) -> Response {
    see_other(&headers, &format!("/visits/{id}/anamnesis"))
}

// --- 3.1 Anamnesis -----------------------------------------------------------------------

#[derive(Template)]
#[template(path = "visit_anamnesis.html")]
struct AnamnesisPage {
    l: Layout,
    s: Shell,
    f: Anamnesis,
    teeth: String,
    errors: Vec<(&'static str, &'static str)>,
    odo: String,
}

impl AnamnesisPage {
    fn error(&self, field: &str) -> Option<&'static str> {
        self.errors
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, m)| *m)
    }

    fn status_is(&self, code: &str) -> bool {
        self.f.complaint_status.map(ComplaintStatus::code) == Some(code)
    }
}

pub async fn anamnesis_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, &ctx, id, "anamnesis", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    let f = visits::anamnesis(&mut tx, head.revision_id).await?;
    let odo = component_data(&mut tx, &ctx, &head, Mode::Pick { surfaces: false }).await?;
    tx.commit().await?;
    let teeth = f
        .teeth
        .iter()
        .map(i16::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    render(&AnamnesisPage {
        l: Layout::for_ctx(&ctx),
        s,
        f,
        teeth,
        errors: vec![],
        odo,
    })
}

#[derive(Deserialize)]
pub struct AnamnesisForm {
    /// "Save and next" was pressed.
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    complaint: String,
    #[serde(default)]
    since_when: String,
    #[serde(default)]
    cause: String,
    #[serde(default)]
    frequency: String,
    #[serde(default)]
    systemic_disease_history: String,
    #[serde(default)]
    complaint_status: String,
    #[serde(default)]
    allergy_confirmed: Option<String>,
    #[serde(default)]
    teeth: String,
}

pub async fn anamnesis_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<AnamnesisForm>,
) -> Result {
    let picks = teeth::parse_picks(&f.teeth, false);
    let mut new = Anamnesis {
        complaint: f.complaint.trim().to_owned(),
        since_when: f.since_when.trim().to_owned(),
        cause: f.cause.trim().to_owned(),
        frequency: f.frequency.trim().to_owned(),
        systemic_disease_history: f.systemic_disease_history.trim().to_owned(),
        complaint_status: ComplaintStatus::parse(&f.complaint_status),
        allergy_confirmed: f.allergy_confirmed.is_some(),
        teeth: picks
            .as_ref()
            .map(|p| p.iter().map(|p| p.tooth).collect())
            .unwrap_or_default(),
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    // The list cannot be confirmed before the allergies were ever asked (D-091).
    if allergies::alert(&mut tx, head.patient_id)
        .await?
        .is_not_asked()
    {
        new.allergy_confirmed = false;
    }
    let out = if picks.is_err() {
        SaveOutcome::Invalid(vec![("teeth", "visit-error-teeth")])
    } else {
        visits::save_anamnesis(&mut tx, &ctx.user, &ctx.client, &head, &new).await?
    };
    match out {
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            let mut tx = state.db.begin().await?;
            let Some((head, s)) = shell(&mut tx, &ctx, id, "anamnesis", None).await? else {
                return Ok(not_found(&ctx));
            };
            let odo = component_data(&mut tx, &ctx, &head, Mode::Pick { surfaces: false }).await?;
            tx.commit().await?;
            let page = AnamnesisPage {
                l: Layout::for_ctx(&ctx),
                s,
                f: new,
                teeth: f.teeth,
                errors,
                odo,
            };
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&page)?).into_response())
        }
        other => {
            tx.commit().await?;
            Ok(see_other(
                &headers,
                &saved_url(id, "anamnesis", outcome_code(&other), f.next.is_some()),
            ))
        }
    }
}

pub(super) fn outcome_code(o: &SaveOutcome) -> &'static str {
    match o {
        SaveOutcome::Saved => "saved",
        SaveOutcome::Unchanged => "unchanged",
        SaveOutcome::Finalized | SaveOutcome::Invalid(_) => "finalized",
    }
}

// --- 3.2.1 Extra-oral --------------------------------------------------------------------

/// The extra-oral fields: (form name, label id).
pub const EXTRAORAL_FIELDS: [(&str, &str); 5] = [
    ("facial_asymmetry", "exo-facial-asymmetry"),
    ("facial_swelling", "exo-facial-swelling"),
    ("skin_colour", "exo-skin-colour"),
    ("temperature", "exo-temperature"),
    ("lymph_node_swelling", "exo-lymph-node-swelling"),
];

#[derive(Template)]
#[template(path = "visit_extraoral.html")]
struct ExtraoralPage {
    l: Layout,
    s: Shell,
    /// (name, label id, value, error id)
    fields: Vec<(&'static str, &'static str, String, Option<&'static str>)>,
}

impl ExtraoralPage {
    /// The "normal finding" text of a field, for the quick fill.
    fn normal_id(&self, field: &str) -> &'static str {
        match field {
            "facial_asymmetry" => "exo-normal-facial-asymmetry",
            "facial_swelling" => "exo-normal-facial-swelling",
            "skin_colour" => "exo-normal-skin-colour",
            _ => "exo-normal-lymph-node-swelling",
        }
    }
}

fn extraoral_fields(
    f: &Extraoral,
    errors: &[(&'static str, &'static str)],
) -> Vec<(&'static str, &'static str, String, Option<&'static str>)> {
    let values = [
        &f.facial_asymmetry,
        &f.facial_swelling,
        &f.skin_colour,
        &f.temperature,
        &f.lymph_node_swelling,
    ];
    EXTRAORAL_FIELDS
        .iter()
        .zip(values)
        .map(|((name, label), v)| {
            let err = errors.iter().find(|(e, _)| e == name).map(|(_, m)| *m);
            (*name, *label, v.clone(), err)
        })
        .collect()
}

pub async fn extraoral_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, &ctx, id, "extraoral", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    let f = visits::extraoral(&mut tx, head.revision_id).await?;
    tx.commit().await?;
    render(&ExtraoralPage {
        l: Layout::for_ctx(&ctx),
        s,
        fields: extraoral_fields(&f, &[]),
    })
}

#[derive(Deserialize)]
pub struct ExtraoralForm {
    /// "Save and next" was pressed.
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    facial_asymmetry: String,
    #[serde(default)]
    facial_swelling: String,
    #[serde(default)]
    skin_colour: String,
    #[serde(default)]
    temperature: String,
    #[serde(default)]
    lymph_node_swelling: String,
}

pub async fn extraoral_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ExtraoralForm>,
) -> Result {
    let new = Extraoral {
        facial_asymmetry: f.facial_asymmetry.trim().to_owned(),
        facial_swelling: f.facial_swelling.trim().to_owned(),
        skin_colour: f.skin_colour.trim().to_owned(),
        temperature: f.temperature.trim().to_owned(),
        lymph_node_swelling: f.lymph_node_swelling.trim().to_owned(),
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    match visits::save_extraoral(&mut tx, &ctx.user, &ctx.client, &head, &new).await? {
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            let mut tx = state.db.begin().await?;
            let Some((_, s)) = shell(&mut tx, &ctx, id, "extraoral", None).await? else {
                return Ok(not_found(&ctx));
            };
            tx.commit().await?;
            let page = ExtraoralPage {
                l: Layout::for_ctx(&ctx),
                s,
                fields: extraoral_fields(&new, &errors),
            };
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&page)?).into_response())
        }
        other => {
            tx.commit().await?;
            Ok(see_other(
                &headers,
                &saved_url(id, "extraoral", outcome_code(&other), f.next.is_some()),
            ))
        }
    }
}

// --- 3.2.2 Intra-oral, odontogram, OHI-S ---------------------------------------------------

pub const INTRAORAL_FIELDS: [(&str, &str); 4] = [
    ("gingiva", "ino-gingiva"),
    ("tongue", "ino-tongue"),
    ("palate", "ino-palate"),
    ("pharynx", "ino-pharynx"),
];

pub struct OhisColumn {
    pub stem: &'static str,
    pub name: &'static str,
    pub debris: Option<i16>,
    pub calculus: Option<i16>,
    /// Score choices 0–3 with "selected".
    pub debris_opts: Vec<(i16, bool)>,
    pub calculus_opts: Vec<(i16, bool)>,
}

#[derive(Template)]
#[template(path = "visit_intraoral.html")]
struct IntraoralPage {
    l: Layout,
    s: Shell,
    fields: Vec<(&'static str, &'static str, String, Option<&'static str>)>,
    last_scaling_date: String,
    /// The date came from an earlier visit and is not saved yet.
    scaling_prefilled: bool,
    columns: Vec<OhisColumn>,
    result: Option<(String, String, String, &'static str, usize)>,
    errors: Vec<(&'static str, &'static str)>,
    odo: String,
}

impl IntraoralPage {
    fn error(&self, field: &str) -> Option<&'static str> {
        self.errors
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, m)| *m)
    }
}

fn ohis_columns(s: &ohis::Scores) -> Vec<OhisColumn> {
    ohis::INDEX
        .iter()
        .enumerate()
        .map(|(i, (stem, name))| OhisColumn {
            stem,
            name,
            debris: s.debris[i],
            calculus: s.calculus[i],
            debris_opts: (0..4).map(|v| (v, s.debris[i] == Some(v))).collect(),
            calculus_opts: (0..4).map(|v| (v, s.calculus[i] == Some(v))).collect(),
        })
        .collect()
}

fn ohis_result(
    s: &ohis::Scores,
    locale: Locale,
) -> Option<(String, String, String, &'static str, usize)> {
    s.compute().map(|r| {
        (
            ohis::hundredths_text(r.di, locale),
            ohis::hundredths_text(r.ci, locale),
            ohis::hundredths_text(r.ohis, locale),
            r.category.message_id(),
            r.n,
        )
    })
}

fn iso(d: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

#[allow(clippy::too_many_arguments)]
fn intraoral_page(
    ctx: &Ctx,
    s: Shell,
    f: &Intraoral,
    scaling_prefilled: bool,
    scores: &ohis::Scores,
    errors: Vec<(&'static str, &'static str)>,
    odo: String,
    last_scaling_raw: Option<String>,
) -> IntraoralPage {
    let values = [&f.gingiva, &f.tongue, &f.palate, &f.pharynx];
    let fields = INTRAORAL_FIELDS
        .iter()
        .zip(values)
        .map(|((name, label), v)| {
            let err = errors.iter().find(|(e, _)| e == name).map(|(_, m)| *m);
            (*name, *label, v.clone(), err)
        })
        .collect();
    IntraoralPage {
        result: ohis_result(scores, ctx.user.locale),
        l: Layout::for_ctx(ctx),
        s,
        fields,
        last_scaling_date: last_scaling_raw
            .unwrap_or_else(|| f.last_scaling_date.map(iso).unwrap_or_default()),
        scaling_prefilled,
        columns: ohis_columns(scores),
        errors,
        odo,
    }
}

pub async fn intraoral_get(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, &ctx, id, "intraoral", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    let saved = visits::intraoral(&mut tx, head.revision_id).await?;
    let (f, prefilled) = match saved {
        Some(f) => (f, false),
        None => {
            let d = visits::last_scaling_prefill(&mut tx, head.patient_id, head.id).await?;
            (
                Intraoral {
                    last_scaling_date: d,
                    ..Intraoral::default()
                },
                d.is_some(),
            )
        }
    };
    let scores = ohis::load(&mut tx, head.revision_id).await?;
    let odo = component_data(&mut tx, &ctx, &head, Mode::Chart).await?;
    tx.commit().await?;
    render(&intraoral_page(
        &ctx,
        s,
        &f,
        prefilled,
        &scores,
        vec![],
        odo,
        None,
    ))
}

#[derive(Deserialize)]
pub struct IntraoralForm {
    /// "Save and next" was pressed.
    #[serde(default)]
    next: Option<String>,
    #[serde(default)]
    gingiva: String,
    #[serde(default)]
    tongue: String,
    #[serde(default)]
    palate: String,
    #[serde(default)]
    pharynx: String,
    #[serde(default)]
    last_scaling_date: String,
    #[serde(flatten)]
    scores: BTreeMap<String, String>,
}

fn parse_scores(m: &BTreeMap<String, String>) -> std::result::Result<ohis::Scores, ()> {
    let mut s = ohis::Scores::default();
    for (i, (stem, _)) in ohis::INDEX.iter().enumerate() {
        for (prefix, slot) in [
            ("debris_", &mut s.debris[i]),
            ("calculus_", &mut s.calculus[i]),
        ] {
            let v = m
                .get(&format!("{prefix}{stem}"))
                .map(|v| v.trim())
                .unwrap_or("");
            *slot = if v.is_empty() {
                None
            } else {
                Some(v.parse::<i16>().map_err(|_| ())?)
            };
        }
    }
    Ok(s)
}

pub async fn intraoral_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<IntraoralForm>,
) -> Result {
    let mut errors = vec![];
    let date = match f.last_scaling_date.trim() {
        "" => None,
        d => {
            let parsed = parse_iso_date(d);
            if parsed.is_none() {
                errors.push(("last_scaling_date", "visit-error-date"));
            }
            parsed
        }
    };
    let scores = parse_scores(&f.scores).unwrap_or_else(|()| {
        errors.push(("ohis", "ohis-error-range"));
        ohis::Scores::default()
    });
    let new = Intraoral {
        gingiva: f.gingiva.trim().to_owned(),
        tongue: f.tongue.trim().to_owned(),
        palate: f.palate.trim().to_owned(),
        pharynx: f.pharynx.trim().to_owned(),
        last_scaling_date: date,
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = if errors.is_empty() {
        visits::save_intraoral(
            &mut tx,
            &ctx.user,
            &ctx.client,
            &head,
            &new,
            &scores,
            today_wib(),
        )
        .await?
    } else {
        SaveOutcome::Invalid(errors)
    };
    match out {
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            let mut tx = state.db.begin().await?;
            let Some((head, s)) = shell(&mut tx, &ctx, id, "intraoral", None).await? else {
                return Ok(not_found(&ctx));
            };
            let odo = component_data(&mut tx, &ctx, &head, Mode::Chart).await?;
            tx.commit().await?;
            let page = intraoral_page(
                &ctx,
                s,
                &new,
                false,
                &scores,
                errors,
                odo,
                Some(f.last_scaling_date.trim().to_owned()),
            );
            Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&page)?).into_response())
        }
        other => {
            tx.commit().await?;
            Ok(see_other(
                &headers,
                &saved_url(id, "intraoral", outcome_code(&other), f.next.is_some()),
            ))
        }
    }
}

// --- The odontogram component's data and JSON endpoints ------------------------------------

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Chart,
    Pick { surfaces: bool },
}

#[derive(Serialize)]
struct ComponentCode {
    code: String,
    group: String,
    label: String,
    takes_surfaces: bool,
    symbol: String,
    colour: Option<String>,
}

#[derive(Serialize)]
struct ComponentData {
    mode: &'static str,
    surfaces: bool,
    editable: bool,
    base: String,
    codes: Vec<ComponentCode>,
    chart: Vec<ChartTooth>,
    labels: BTreeMap<&'static str, String>,
    /// Complaint teeth of 3.1, marked on the chart (chart mode only).
    complaint: Vec<i16>,
}

/// Every string the component shows; it contains no text of its own (ODO-05).
pub const COMPONENT_LABELS: &[&str] = &[
    "odo-chart",
    "odo-complaint",
    "odo-tooth",
    "odo-upper-right",
    "odo-upper-left",
    "odo-lower-left",
    "odo-lower-right",
    "odo-primary",
    "odo-surface-m",
    "odo-surface-o",
    "odo-surface-d",
    "odo-surface-v",
    "odo-surface-l",
    "odo-surfaces",
    "odo-code",
    "odo-note",
    "odo-add",
    "odo-remove",
    "odo-save",
    "odo-cancel",
    "odo-reset",
    "odo-history",
    "odo-history-empty",
    "odo-caries",
    "odo-calculus",
    "odo-yes",
    "odo-no",
    "odo-unset",
    "odo-arrow",
    "odo-arrow-none",
    "odo-arrow-left",
    "odo-arrow-right",
    "odo-arrow-rotate-left",
    "odo-arrow-rotate-right",
    "odo-from-earlier",
    "odo-this-visit",
    "odo-saved",
    "odo-error-save",
    "odo-group-condition",
    "odo-group-material",
    "odo-group-restoration",
    "odo-group-prosthesis",
    "odo-picked",
    "odo-pick-none",
    "odo-close",
    "odo-no-entries",
    "odo-choose-code",
    "odo-unsaved",
    "odo-will-save",
    "odo-reset-confirm",
];

pub(super) async fn component_data(
    conn: &mut PgConnection,
    ctx: &Ctx,
    head: &VisitHead,
    mode: Mode,
) -> anyhow::Result<String> {
    let tr = ctx.tr();
    let codes = odo::codes(conn).await?;
    let chart = odo::chart(conn, head.patient_id, Some(head)).await?;
    let complaint =
        match mode {
            Mode::Chart => sqlx::query_scalar!(
                "SELECT tooth_fdi FROM anamnesis_tooth WHERE revision_id = $1 ORDER BY tooth_fdi",
                head.revision_id
            )
            .fetch_all(&mut *conn)
            .await?,
            Mode::Pick { .. } => vec![],
        };
    let data = ComponentData {
        mode: match mode {
            Mode::Chart => "chart",
            Mode::Pick { .. } => "pick",
        },
        surfaces: matches!(mode, Mode::Pick { surfaces: true }),
        editable: head.is_draft(),
        base: format!("/visits/{}/teeth", head.id),
        codes: codes
            .into_iter()
            .map(|c| ComponentCode {
                label: match tr.locale {
                    Locale::Id => c.label_id,
                    Locale::En => c.label_en,
                },
                code: c.code,
                group: c.group,
                takes_surfaces: c.takes_surfaces,
                symbol: c.symbol,
                colour: c.colour,
            })
            .collect(),
        chart,
        labels: COMPONENT_LABELS.iter().map(|id| (*id, tr.t(id))).collect(),
        complaint,
    };
    // Embedded in a <script type="application/json">: keep `</` out of it.
    Ok(serde_json::to_string(&data)?.replace("</", "<\\/"))
}

#[derive(Serialize)]
struct ToothReply {
    tooth: Option<ChartTooth>,
    error: Option<String>,
}

fn tooth_error(status: StatusCode, msg: String) -> Response {
    (
        status,
        Json(ToothReply {
            tooth: None,
            error: Some(msg),
        }),
    )
        .into_response()
}

/// `POST /visits/{id}/teeth/{fdi}`: stores the tooth's full state (JSON).
pub async fn tooth_save(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, fdi)): Path<(i64, i16)>,
    Json(body): Json<ToothState>,
) -> Result {
    let tr = ctx.tr();
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(tooth_error(StatusCode::NOT_FOUND, tr.t("error-not-found")));
    };
    match odo::save_tooth(&mut tx, &ctx.user, &ctx.client, &head, fdi, &body).await? {
        SaveTooth::Saved(state) => {
            tx.commit().await?;
            Ok(Json(ToothReply {
                tooth: Some(ChartTooth {
                    tooth: fdi,
                    source: odo::Source::Visit,
                    visit_no: Some(head.visit_no),
                    visit_at: Some(head.visit_at),
                    date: None,
                    notation: odo::notation(&state.entries),
                    state,
                }),
                error: None,
            })
            .into_response())
        }
        SaveTooth::Finalized => Ok(tooth_error(
            StatusCode::CONFLICT,
            tr.t("visit-msg-finalized"),
        )),
        SaveTooth::Invalid(e) => Ok(tooth_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            tr.t(e.message_id()),
        )),
    }
}

/// `POST /visits/{id}/teeth/{fdi}/reset`: drops this visit's state of the tooth and
/// returns what shows instead.
pub async fn tooth_reset(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, fdi)): Path<(i64, i16)>,
) -> Result {
    let tr = ctx.tr();
    if !teeth::is_fdi(fdi) {
        return Ok(tooth_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            tr.t("odo-error-tooth"),
        ));
    }
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(tooth_error(StatusCode::NOT_FOUND, tr.t("error-not-found")));
    };
    if odo::reset_tooth(&mut tx, &ctx.user, &ctx.client, &head, fdi)
        .await?
        .is_none()
    {
        return Ok(tooth_error(
            StatusCode::CONFLICT,
            tr.t("visit-msg-finalized"),
        ));
    }
    let tooth = odo::chart(&mut tx, head.patient_id, Some(&head))
        .await?
        .into_iter()
        .find(|t| t.tooth == fdi);
    tx.commit().await?;
    Ok(Json(ToothReply { tooth, error: None }).into_response())
}

/// `GET /visits/{id}/teeth/{fdi}/history`: finalized states of the tooth (ODO-04).
pub async fn tooth_history(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, fdi)): Path<(i64, i16)>,
) -> Result {
    let tr = ctx.tr();
    if !teeth::is_fdi(fdi) {
        return Ok(tooth_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            tr.t("odo-error-tooth"),
        ));
    }
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(tooth_error(StatusCode::NOT_FOUND, tr.t("error-not-found")));
    };
    let list = odo::history(&mut tx, head.patient_id, fdi).await?;
    visits::record_view(&mut tx, &ctx.user, &ctx.client, &head).await?;
    tx.commit().await?;
    Ok(Json(list).into_response())
}

// --- 3.3 Attachments ---------------------------------------------------------------------

#[derive(Template)]
#[template(path = "visit_attachments.html")]
struct AttachmentsPage {
    l: Layout,
    s: Shell,
    list: String,
}

pub async fn attachments_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, &ctx, id, "attachments", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    let list = AttachmentList::load(&mut tx, &ctx, head.patient_id, Some(&head), None).await?;
    tx.commit().await?;
    render(&AttachmentsPage {
        l: Layout::for_ctx(&ctx),
        s,
        list: att_web::render_list(&list)?,
    })
}

// --- 3.4 Diagnoses -------------------------------------------------------------------------

pub struct DxRow {
    pub id: i64,
    pub code: String,
    pub label: String,
    pub teeth: String,
    pub is_primary: bool,
    pub note: String,
}

#[derive(Template)]
#[template(path = "visit_diagnoses.html")]
struct DiagnosesPage {
    l: Layout,
    s: Shell,
    rows: Vec<DxRow>,
    results: String,
    q: String,
    code: String,
    teeth: String,
    note: String,
    error: Option<&'static str>,
    odo: String,
    /// The teeth field was filled from the complaint teeth of 3.1.
    teeth_from_complaint: bool,
    /// Findings charted in this visit with an ICD-10 starting point: (text, link).
    suggestions: Vec<(String, String)>,
}

/// Where to start the ICD-10 search for a charted finding (a code prefix to browse,
/// not a diagnosis): caries K02, wear K03, pulp and periapical K04, eruption K00/K01,
/// retained root K08.3, crown fracture S02.5.
pub fn icd_start(condition: &str) -> Option<&'static str> {
    Some(match condition {
        "car" => "K02",
        "att" => "K03.0",
        "abr" => "K03.1",
        "calculus" => "K03.6",
        "nvt" => "K04",
        "ano" => "K00",
        "pre" => "K00.6",
        "imv" | "une" => "K01",
        "rrx" => "K08.3",
        "cfr" => "S02.5",
        _ => return None,
    })
}

/// Charted findings of this revision grouped by ICD-10 starting point, in chart order.
async fn dx_suggestions(
    conn: &mut PgConnection,
    tr: &Tr,
    head: &VisitHead,
) -> anyhow::Result<Vec<(String, String)>> {
    let rows = sqlx::query!(
        r#"SELECT e.tooth_fdi AS "tooth!", e.condition_code AS "code!",
                  c.label_id AS "label_id!", c.label_en AS "label_en!"
           FROM odontogram_entry e JOIN tooth_condition_code c ON c.code = e.condition_code
           WHERE e.revision_id = $1
           UNION
           SELECT t.tooth_fdi, 'car', c.label_id, c.label_en
           FROM odontogram_tooth t JOIN tooth_condition_code c ON c.code = 'car'
           WHERE t.revision_id = $1 AND t.has_caries
           UNION
           SELECT t.tooth_fdi, 'calculus', '', ''
           FROM odontogram_tooth t WHERE t.revision_id = $1 AND t.has_calculus
           ORDER BY 1"#,
        head.revision_id
    )
    .fetch_all(conn)
    .await?;
    // (start, label, teeth) in first-seen order.
    let mut groups: Vec<(&'static str, String, Vec<i16>)> = vec![];
    for r in rows {
        let Some(start) = icd_start(&r.code) else {
            continue;
        };
        let label = match (r.code.as_str(), tr.locale) {
            ("calculus", _) => tr.t("ohis-calculus"),
            (_, Locale::Id) => r.label_id,
            (_, Locale::En) => r.label_en,
        };
        match groups.iter_mut().find(|g| g.0 == start) {
            Some(g) => {
                if !g.2.contains(&r.tooth) {
                    g.2.push(r.tooth);
                }
            }
            None => groups.push((start, label, vec![r.tooth])),
        }
    }
    Ok(groups
        .into_iter()
        .map(|(start, label, teeth)| {
            let list: Vec<String> = teeth.iter().map(i16::to_string).collect();
            let text = tr.tn(
                "dx-suggest",
                &[
                    ("finding", label.as_str()),
                    ("teeth", list.join(", ").as_str()),
                    ("code", start),
                ],
            );
            let link = format!(
                "/visits/{}/diagnoses?q={start}&teeth={}#dx-add",
                head.id,
                list.join("+")
            );
            (text, link)
        })
        .collect())
}

async fn diagnoses_render(
    state: &AppState,
    ctx: &Ctx,
    id: i64,
    msg: Option<&str>,
    form: (String, String, String),
    q: &str,
    error: Option<&'static str>,
) -> Result<Option<DiagnosesPage>> {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, ctx, id, "diagnoses", msg).await? else {
        return Ok(None);
    };
    let locale = ctx.user.locale;
    let rows = diagnoses::list(&mut tx, head.revision_id)
        .await?
        .into_iter()
        .map(|d| DxRow {
            id: d.id,
            label: d.label(locale).to_owned(),
            code: d.code.clone().unwrap_or_default(),
            teeth: teeth::picks_text(&d.teeth),
            is_primary: d.is_primary,
            note: d.note.unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    let q = q.trim();
    let found = icd::search(&mut tx, CodeSet::Icd10, q, q.is_empty()).await?;
    let odo = component_data(&mut tx, ctx, &head, Mode::Pick { surfaces: true }).await?;
    let suggestions = dx_suggestions(&mut tx, &ctx.tr(), &head).await?;
    // The first diagnosis usually concerns the complaint: start from its teeth.
    let (code, mut teeth, note) = form;
    let mut teeth_from_complaint = false;
    if teeth.is_empty() && error.is_none() && rows.is_empty() {
        let complaint: Vec<i16> = sqlx::query_scalar!(
            "SELECT tooth_fdi FROM anamnesis_tooth WHERE revision_id = $1 ORDER BY tooth_fdi",
            head.revision_id
        )
        .fetch_all(&mut *tx)
        .await?;
        if !complaint.is_empty() {
            teeth = complaint
                .iter()
                .map(i16::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            teeth_from_complaint = true;
        }
    }
    tx.commit().await?;
    Ok(Some(DiagnosesPage {
        l: Layout::for_ctx(ctx),
        s,
        rows,
        results: render_results(ctx, &found, q, Some(&code))?,
        q: q.to_owned(),
        code,
        teeth,
        note,
        error,
        odo,
        teeth_from_complaint,
        suggestions,
    }))
}

#[derive(Deserialize)]
pub struct DxQuery {
    msg: Option<String>,
    /// ICD-10 search to start with (from a charted finding).
    q: Option<String>,
    /// Teeth to fill in (from a charted finding).
    teeth: Option<String>,
}

pub async fn diagnoses_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<DxQuery>,
) -> Result {
    let form = (
        String::new(),
        q.teeth.unwrap_or_default().trim().to_owned(),
        String::new(),
    );
    let search = q.q.unwrap_or_default();
    match diagnoses_render(&state, &ctx, id, q.msg.as_deref(), form, &search, None).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct DxForm {
    #[serde(default)]
    code: String,
    #[serde(default)]
    teeth: String,
    #[serde(default)]
    note: String,
}

pub async fn diagnosis_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<DxForm>,
) -> Result {
    let picks: std::result::Result<Vec<Pick>, teeth::BadTeeth> = teeth::parse_picks(&f.teeth, true);
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = match (&picks, f.code.trim()) {
        (Err(_), _) => diagnoses::Outcome::Invalid("visit-error-teeth"),
        (_, "") => diagnoses::Outcome::Invalid("dx-error-code"),
        (Ok(p), code) => {
            diagnoses::add(&mut tx, &ctx.user, &ctx.client, &head, code, p, &f.note).await?
        }
    };
    match out {
        diagnoses::Outcome::Done => {
            tx.commit().await?;
            Ok(see_other(&headers, &step_url(id, "diagnoses", "dx_added")))
        }
        diagnoses::Outcome::Finalized => {
            Ok(see_other(&headers, &step_url(id, "diagnoses", "finalized")))
        }
        diagnoses::Outcome::NotFound => Ok(not_found(&ctx)),
        diagnoses::Outcome::Invalid(e) => {
            tx.rollback().await?;
            let form = (f.code.trim().to_owned(), f.teeth, f.note);
            match diagnoses_render(&state, &ctx, id, None, form, "", Some(e)).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(&ctx)),
            }
        }
    }
}

#[derive(Deserialize)]
pub struct DxActForm {
    action: String,
}

/// `POST /visits/{id}/diagnoses/{did}`: `remove` or `primary`.
pub async fn diagnosis_act(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, did)): Path<(i64, i64)>,
    Form(f): Form<DxActForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let (out, msg) = match f.action.as_str() {
        "remove" => (
            diagnoses::remove(&mut tx, &ctx.user, &ctx.client, &head, did).await?,
            "dx_removed",
        ),
        "primary" => (
            diagnoses::make_primary(&mut tx, &ctx.user, &ctx.client, &head, did).await?,
            "saved",
        ),
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    match out {
        diagnoses::Outcome::Done => {
            tx.commit().await?;
            Ok(see_other(&headers, &step_url(id, "diagnoses", msg)))
        }
        diagnoses::Outcome::Finalized => {
            Ok(see_other(&headers, &step_url(id, "diagnoses", "finalized")))
        }
        diagnoses::Outcome::NotFound | diagnoses::Outcome::Invalid(_) => Ok(not_found(&ctx)),
    }
}

// --- ICD-10 search (htmx partial) -----------------------------------------------------------

pub struct ResultRow {
    pub code: String,
    pub label: String,
    pub selectable: bool,
    pub shortlist: bool,
    pub checked: bool,
}

#[derive(Template)]
#[template(path = "icd_results.html")]
struct ResultsPartial {
    l: Layout,
    rows: Vec<ResultRow>,
    q: String,
    /// A code in the list is the current pick: the shortlist opens to show it.
    has_checked: bool,
}

/// Labels come from several sources in mixed case; show them with a capital first letter.
fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

pub(super) fn render_results(
    ctx: &Ctx,
    found: &[CodeRow],
    q: &str,
    selected: Option<&str>,
) -> anyhow::Result<String> {
    let locale = ctx.user.locale;
    let rows = found
        .iter()
        .map(|c| ResultRow {
            code: c.code.clone(),
            label: capitalized(c.label(locale)),
            selectable: c.is_billable,
            shortlist: c.is_dental_shortlist,
            checked: selected == Some(c.code.as_str()),
        })
        .collect::<Vec<ResultRow>>();
    Ok(ResultsPartial {
        l: Layout::for_ctx(ctx),
        has_checked: rows.iter().any(|r| r.checked),
        rows,
        q: q.to_owned(),
    }
    .render()?)
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

/// `GET /icd10/search?q=`: a code or words. Not patient data, so a GET is fine.
pub async fn icd10_search(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<SearchQuery>,
) -> Result {
    let q = q.q.chars().take(100).collect::<String>();
    let mut conn = state.db.acquire().await?;
    let found = icd::search(&mut conn, CodeSet::Icd10, &q, false).await?;
    Ok(axum::response::Html(render_results(&ctx, &found, &q, None)?).into_response())
}
