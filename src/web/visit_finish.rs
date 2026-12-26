//! Visit editor, steps 3.5–3.7 and "Plan and finalize" (MR-10–17; D-019–D-022, D-038,
//! D-049, D-080–D-084), plus the revision history and diff. Admin only.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use time::OffsetDateTime;

use super::guard::{Ctx, see_other};
use super::visits::{
    Mode, MsgQuery, Shell, component_data, err_url, error_text, not_found, outcome_code,
    render_results, shell, step_url,
};
use super::{AppState, Layout, Result, error_page_tr, local_time_text, render};
use crate::catalogue::{self, TemplateKind};
use crate::i18n::Locale;
use crate::icd;
use crate::patients::allergies;
use crate::patients::identity::{Insurance, parse_iso_date, today_wib};
use crate::refdata::CodeSet;
use crate::visits::consent::{self, ConsentForm, Decision, InfoItem};
use crate::visits::diagnoses::Outcome;
use crate::visits::lifecycle::{self, AmendOutcome, Blocker, FinalizeOutcome, Plan};
use crate::visits::prescription::{self, Dispensing, DosageForm, NewLine};
use crate::visits::procedures::{self, NewProcedure};
use crate::visits::{self, SaveOutcome, teeth};

fn outcome_redirect(
    headers: &HeaderMap,
    ctx: &Ctx,
    id: i64,
    step: &str,
    ok: &str,
    out: Outcome,
) -> Response {
    match out {
        Outcome::Done => see_other(headers, &step_url(id, step, ok)),
        Outcome::Finalized => see_other(headers, &step_url(id, step, "finalized")),
        Outcome::NotFound => not_found(ctx),
        Outcome::Invalid(e) => see_other(headers, &err_url(id, step, e)),
    }
}

// --- 3.5 Consent -------------------------------------------------------------------------

pub struct ItemRow {
    pub code: &'static str,
    pub label: &'static str,
    pub content: String,
    pub given: bool,
}

pub struct ScanOption {
    pub id: i64,
    pub label: String,
    pub selected: bool,
}

#[derive(Template)]
#[template(path = "visit_consent.html")]
struct ConsentPage {
    l: Layout,
    s: Shell,
    saved: bool,
    required: bool,
    reason_id: &'static str,
    flagged: Vec<String>,
    is_bpjs: bool,
    f: ConsentForm,
    items: Vec<ItemRow>,
    decision: &'static str,
    signed_at: Option<String>,
    scans: Vec<ScanOption>,
    problems: Vec<&'static str>,
    errors: Vec<(&'static str, &'static str)>,
    error: Option<String>,
    /// The patient as signer (name, age, address), for the "patient signs" quick fill.
    patient_signer: (String, String, String),
    /// The linked scan of the signed form.
    scan_id: Option<i64>,
}

impl ConsentPage {
    /// The form was printed and that print is still valid.
    fn printed(&self) -> bool {
        self.s
            .docs
            .iter()
            .any(|d| d.type_id == "doc-type-consent" && !d.is_void)
    }

    fn e(&self, field: &str) -> Option<&'static str> {
        self.errors
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, m)| *m)
    }
}

async fn consent_render(
    state: &AppState,
    ctx: &Ctx,
    id: i64,
    q: &MsgQuery,
    typed: Option<ConsentForm>,
    errors: Vec<(&'static str, &'static str)>,
) -> Result<Option<ConsentPage>> {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, ctx, id, "consent", q.msg.as_deref()).await? else {
        return Ok(None);
    };
    let req = consent::requirement(&mut tx, &head).await?;
    let saved = consent::load(&mut tx, head.revision_id).await?;
    let f = match (typed, &saved) {
        (Some(f), _) => f,
        (None, Some(c)) => ConsentForm {
            procedure_text: c.procedure_text.clone(),
            items: c.items.clone(),
            signer_name: c.signer_name.clone(),
            signer_age: c.signer_age.clone(),
            signer_address: c.signer_address.clone(),
            signer_relationship: c.signer_relationship.clone(),
            bpjs_not_covered: c.bpjs_not_covered,
            bpjs_not_covered_reason: c.bpjs_not_covered_reason.clone().unwrap_or_default(),
            witness_names: c.witness_names.clone().unwrap_or_default(),
            decision: c.decision,
            scan_attachment_id: c.scan_attachment_id,
        },
        (None, None) => consent::prefill(&mut tx, &head, ctx.user.locale).await?,
    };
    let me = consent::prefill(&mut tx, &head, ctx.user.locale).await?;
    let patient_signer = (me.signer_name, me.signer_age, me.signer_address);
    let scans = sqlx::query!(
        r#"SELECT id, kind AS "kind: crate::attachments::Kind", created_at FROM attachment
           WHERE patient_id = $1 AND archived_at IS NULL
             AND (visit_id = $2 OR kind = 'signed_document_scan')
           ORDER BY id DESC LIMIT 50"#,
        head.patient_id,
        head.id
    )
    .fetch_all(&mut *tx)
    .await?;
    let problems = consent::problems(&mut tx, &head)
        .await?
        .into_iter()
        .map(|p| Blocker::Consent(p).message_id())
        .collect();
    tx.commit().await?;
    let tr = ctx.tr();
    let items = consent::INFO_ITEMS
        .iter()
        .map(|code| {
            let it = f.items.iter().find(|i| i.item == *code);
            ItemRow {
                code,
                label: consent::item_message_id(code),
                content: it.map(|i| i.content.clone()).unwrap_or_default(),
                given: it.is_some_and(|i| i.given),
            }
        })
        .collect();
    Ok(Some(ConsentPage {
        l: Layout::for_ctx(ctx),
        saved: saved.is_some(),
        required: req.required(),
        reason_id: req.reason().message_id(),
        flagged: req.flagged.iter().map(|(_, n)| n.clone()).collect(),
        is_bpjs: s.insurance == Insurance::Bpjs,
        decision: f.decision.map_or("", Decision::code),
        signed_at: saved
            .as_ref()
            .and_then(|c| c.signed_on_paper_at)
            .map(local_time_text),
        scans: scans
            .into_iter()
            .map(|a| ScanOption {
                id: a.id,
                label: format!(
                    "#{} · {} · {}",
                    a.id,
                    tr.t(a.kind.message_id()),
                    local_time_text(a.created_at)
                ),
                selected: f.scan_attachment_id == Some(a.id),
            })
            .collect(),
        problems,
        items,
        scan_id: saved.as_ref().and_then(|c| c.scan_attachment_id),
        f,
        s,
        errors,
        error: error_text(&tr, q.err.as_deref()),
        patient_signer,
    }))
}

pub async fn consent_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    match consent_render(&state, &ctx, id, &q, None, vec![]).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct ConsentFormIn {
    #[serde(default)]
    procedure_text: String,
    #[serde(default)]
    signer_name: String,
    #[serde(default)]
    signer_age: String,
    #[serde(default)]
    signer_address: String,
    #[serde(default)]
    signer_relationship: String,
    #[serde(default)]
    bpjs_not_covered: Option<String>,
    #[serde(default)]
    bpjs_not_covered_reason: String,
    #[serde(default)]
    witness_names: String,
    #[serde(default)]
    decision: String,
    #[serde(default)]
    scan_attachment_id: String,
    #[serde(flatten)]
    rest: std::collections::BTreeMap<String, String>,
}

pub async fn consent_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ConsentFormIn>,
) -> Result {
    let items = consent::INFO_ITEMS
        .iter()
        .map(|code| InfoItem {
            item: (*code).to_owned(),
            content: f
                .rest
                .get(&format!("item_{code}"))
                .map(|v| v.trim().to_owned())
                .unwrap_or_default(),
            given: f.rest.contains_key(&format!("given_{code}")),
        })
        .collect();
    let form = ConsentForm {
        procedure_text: f.procedure_text,
        items,
        signer_name: f.signer_name,
        signer_age: f.signer_age,
        signer_address: f.signer_address,
        signer_relationship: f.signer_relationship,
        bpjs_not_covered: f.bpjs_not_covered.is_some(),
        bpjs_not_covered_reason: f.bpjs_not_covered_reason,
        witness_names: f.witness_names,
        decision: Decision::parse(f.decision.trim()),
        scan_attachment_id: f.scan_attachment_id.trim().parse().ok(),
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    match consent::save(&mut tx, &ctx.user, &ctx.client, &head, &form).await? {
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            let q = MsgQuery {
                msg: None,
                err: None,
            };
            match consent_render(&state, &ctx, id, &q, Some(form), errors).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(&ctx)),
            }
        }
        other => {
            tx.commit().await?;
            Ok(see_other(
                &headers,
                &step_url(id, "consent", outcome_code(&other)),
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct SignedForm {
    action: String,
}

/// `POST /visits/{id}/consent/signed`: `sign` or `unsign` (D-020).
pub async fn consent_signed(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<SignedForm>,
) -> Result {
    let signed = match f.action.as_str() {
        "sign" => true,
        "unsign" => false,
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = consent::set_signed(&mut tx, &ctx.user, &ctx.client, &head, signed).await?;
    if out == Outcome::Done {
        tx.commit().await?;
    }
    let ok = if signed { "signed" } else { "unsigned" };
    Ok(outcome_redirect(&headers, &ctx, id, "consent", ok, out))
}

// --- 3.6 Procedures ----------------------------------------------------------------------

pub struct ProcRow {
    pub id: i64,
    pub code: String,
    pub label: String,
    pub item: String,
    pub teeth: String,
    pub quantity: i16,
    pub note: String,
    pub aftercare: String,
    pub requires_consent: bool,
    pub covered: bool,
}

pub struct ItemOption {
    pub id: i64,
    pub name: String,
    pub code: String,
    pub flags: String,
}

pub struct TemplateOption {
    pub id: i64,
    pub title: String,
}

#[derive(Template)]
#[template(path = "visit_procedures.html")]
struct ProceduresPage {
    l: Layout,
    s: Shell,
    rows: Vec<ProcRow>,
    items: Vec<ItemOption>,
    templates: Vec<TemplateOption>,
    results: String,
    error: Option<String>,
    odo: String,
    /// The add form: as typed after an error, else empty with the diagnoses' teeth while
    /// no procedure is recorded.
    f: ProcForm,
    /// The teeth were filled in from the diagnoses.
    teeth_from_dx: bool,
}

pub async fn procedures_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    match procedures_render(&state, &ctx, id, q.msg.as_deref(), None, q.err.as_deref()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

async fn procedures_render(
    state: &AppState,
    ctx: &Ctx,
    id: i64,
    msg: Option<&str>,
    typed: Option<ProcForm>,
    err: Option<&str>,
) -> Result<Option<ProceduresPage>> {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, ctx, id, "procedures", msg).await? else {
        return Ok(None);
    };
    let locale = ctx.user.locale;
    let rows: Vec<ProcRow> = procedures::list(&mut tx, head.revision_id)
        .await?
        .into_iter()
        .map(|p| ProcRow {
            id: p.id,
            label: p.code_label(locale).to_owned(),
            code: p.code.clone().unwrap_or_default(),
            item: p.item_name.clone().unwrap_or_default(),
            teeth: teeth::picks_text(&p.teeth),
            quantity: p.quantity,
            note: p.note.clone().unwrap_or_default(),
            aftercare: p.aftercare.clone().unwrap_or_default(),
            requires_consent: p.requires_consent,
            covered: p.consent_id.is_some(),
        })
        .collect();
    let tr = ctx.tr();
    let items = catalogue::price_items(&mut tx, true, today_wib())
        .await?
        .into_iter()
        .map(|i| {
            let mut flags = vec![];
            if i.requires_consent {
                flags.push(tr.t("cat-requires-consent"));
            }
            if i.bpjs_covered {
                flags.push(tr.t("cat-bpjs-covered"));
            }
            ItemOption {
                id: i.id,
                name: i.name,
                code: i.default_code.unwrap_or_default(),
                flags: flags.join(", "),
            }
        })
        .collect();
    let templates = catalogue::templates(&mut tx, Some(TemplateKind::Aftercare), true)
        .await?
        .into_iter()
        .map(|t| TemplateOption {
            id: t.id,
            title: t.title,
        })
        .collect();
    // The first procedure usually treats what was diagnosed: start from those teeth.
    let mut start: Vec<teeth::Pick> = vec![];
    if rows.is_empty() && typed.is_none() {
        for d in crate::visits::diagnoses::list(&mut tx, head.revision_id).await? {
            for p in d.teeth {
                if !start.iter().any(|s| s.tooth == p.tooth) {
                    start.push(p);
                }
            }
        }
        start.sort_by_key(|p| p.tooth);
    }
    let teeth_from_dx = !start.is_empty();
    let f = typed.unwrap_or_else(|| ProcForm {
        teeth: teeth::picks_value(&start),
        quantity: "1".into(),
        ..ProcForm::default()
    });
    // A code chosen before an error stays chosen: the list then starts at that code.
    let code = Some(f.code.trim().to_owned()).filter(|c| !c.is_empty());
    let search = code.as_deref().unwrap_or("");
    let found = icd::search(&mut tx, CodeSet::Icd9cm, search, true).await?;
    let odo = component_data(&mut tx, ctx, &head, Mode::Pick { surfaces: true }).await?;
    tx.commit().await?;
    Ok(Some(ProceduresPage {
        results: render_results(ctx, &found, search, code.as_deref())?,
        f,
        teeth_from_dx,
        l: Layout::for_ctx(ctx),
        s,
        rows,
        items,
        templates,
        error: error_text(&tr, err),
        odo,
    }))
}

/// The add form again, as typed, with the error (422).
async fn procedures_again(state: &AppState, ctx: &Ctx, id: i64, f: ProcForm, err: &str) -> Result {
    match procedures_render(state, ctx, id, None, Some(f), Some(err)).await? {
        Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
        None => Ok(not_found(ctx)),
    }
}

#[derive(Deserialize, Default, Clone)]
pub struct ProcForm {
    #[serde(default)]
    code: String,
    #[serde(default)]
    price_item_id: String,
    #[serde(default)]
    quantity: String,
    #[serde(default)]
    teeth: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    aftercare: String,
    #[serde(default)]
    aftercare_template: String,
}

/// The typed aftercare, or the chosen template's Indonesian body when nothing was typed
/// (printed on the Indonesian nota, G-02, D-021).
pub(super) async fn template_text(
    conn: &mut sqlx::PgConnection,
    typed: &str,
    template: &str,
    kind: TemplateKind,
) -> anyhow::Result<String> {
    if !typed.trim().is_empty() {
        return Ok(typed.to_owned());
    }
    let Ok(id) = template.trim().parse::<i64>() else {
        return Ok(String::new());
    };
    Ok(catalogue::templates(conn, Some(kind), true)
        .await?
        .into_iter()
        .find(|t| t.id == id)
        .map(|t| t.body_id)
        .unwrap_or_default())
}

fn quantity(s: &str) -> i16 {
    match s.trim() {
        "" => 1,
        q => q.parse().unwrap_or(0),
    }
}

pub async fn procedure_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ProcForm>,
) -> Result {
    let Ok(picks) = teeth::parse_picks(&f.teeth, true) else {
        return procedures_again(&state, &ctx, id, f, "visit-error-teeth").await;
    };
    let typed = f.clone();
    let mut tx = state.db.begin().await?;
    let aftercare = template_text(
        &mut tx,
        &f.aftercare,
        &f.aftercare_template,
        TemplateKind::Aftercare,
    )
    .await?;
    let new = NewProcedure {
        code: f.code,
        price_item_id: f.price_item_id.trim().parse().ok(),
        quantity: quantity(&f.quantity),
        teeth: picks,
        note: f.note,
        aftercare,
    };
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = procedures::add(&mut tx, &ctx.user, &ctx.client, &head, &new).await?;
    if let Outcome::Invalid(e) = out {
        tx.rollback().await?;
        return procedures_again(&state, &ctx, id, typed, e).await;
    }
    if out == Outcome::Done {
        tx.commit().await?;
    }
    Ok(outcome_redirect(
        &headers,
        &ctx,
        id,
        "procedures",
        "proc_added",
        out,
    ))
}

#[derive(Deserialize)]
pub struct ProcActForm {
    action: String,
    #[serde(default)]
    quantity: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    aftercare: String,
}

/// `POST /visits/{id}/procedures/{pid}`: `update` or `remove`.
pub async fn procedure_act(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, pid)): Path<(i64, i64)>,
    Form(f): Form<ProcActForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let (out, ok) = match f.action.as_str() {
        "update" => (
            procedures::update(
                &mut tx,
                &ctx.user,
                &ctx.client,
                &head,
                pid,
                quantity(&f.quantity),
                &f.note,
                &f.aftercare,
            )
            .await?,
            "saved",
        ),
        "remove" => (
            procedures::remove(&mut tx, &ctx.user, &ctx.client, &head, pid).await?,
            "proc_removed",
        ),
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    if out == Outcome::Done {
        tx.commit().await?;
    }
    Ok(outcome_redirect(&headers, &ctx, id, "procedures", ok, out))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

/// `GET /icd9cm/search?q=`: a code or words. Not patient data, so a GET is fine.
pub async fn icd9_search(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<SearchQuery>,
) -> Result {
    let q = q.q.chars().take(100).collect::<String>();
    let mut conn = state.db.acquire().await?;
    let found = icd::search(&mut conn, CodeSet::Icd9cm, &q, false).await?;
    Ok(axum::response::Html(render_results(&ctx, &found, &q, None)?).into_response())
}

// --- 3.7 Prescription --------------------------------------------------------------------

pub struct RxRow {
    pub id: i64,
    pub line_no: i16,
    pub drug: String,
    pub form_id: &'static str,
    pub quantity: String,
    pub signa: String,
    /// Active allergens the drug name matches (SR-16).
    pub allergy: String,
}

pub struct DrugOption {
    pub id: i64,
    pub label: String,
    /// The drug's defaults, copied into the form fields when it is picked (app.js).
    pub name: String,
    pub strength: String,
    pub form: &'static str,
    pub quantity: String,
    pub signa: String,
}

#[derive(Template)]
#[template(path = "visit_prescription.html")]
struct PrescriptionPage {
    l: Layout,
    s: Shell,
    dispensing: &'static str,
    rows: Vec<RxRow>,
    drugs: Vec<DrugOption>,
    forms: Vec<(&'static str, &'static str)>,
    error: Option<String>,
    /// The add form: as typed after an error, else empty.
    f: RxForm,
}

pub async fn prescription_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    match prescription_render(&state, &ctx, id, q.msg.as_deref(), None, q.err.as_deref()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

async fn prescription_render(
    state: &AppState,
    ctx: &Ctx,
    id: i64,
    msg: Option<&str>,
    typed: Option<RxForm>,
    err: Option<&str>,
) -> Result<Option<PrescriptionPage>> {
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, ctx, id, "prescription", msg).await? else {
        return Ok(None);
    };
    let rx = prescription::load(&mut tx, head.revision_id).await?;
    let allergens: Vec<String> = allergies::active(&mut tx, head.patient_id)
        .await?
        .into_iter()
        .map(|a| a.allergen)
        .collect();
    let drugs = catalogue::drugs(&mut tx, true).await?;
    tx.commit().await?;
    let tr = ctx.tr();
    let rows = rx
        .lines
        .iter()
        .map(|l| RxRow {
            id: l.id,
            line_no: l.line_no,
            drug: format!("{} {}", l.drug_name, l.strength).trim().to_owned(),
            form_id: l.dosage_form.message_id(),
            quantity: match &l.quantity_unit {
                Some(u) => format!("{} {u}", l.quantity),
                None => l.quantity.to_string(),
            },
            signa: l.signa.clone(),
            allergy: prescription::allergy_hits(&l.drug_name, &allergens).join(", "),
        })
        .collect();
    Ok(Some(PrescriptionPage {
        f: typed.unwrap_or_default(),
        l: Layout::for_ctx(ctx),
        s,
        dispensing: rx.dispensing.map_or("", Dispensing::code),
        rows,
        drugs: drugs
            .into_iter()
            .map(|d| DrugOption {
                id: d.id,
                label: format!(
                    "{} {} · {}",
                    d.name,
                    d.strength,
                    tr.t(d.dosage_form.message_id())
                ),
                form: d.dosage_form.code(),
                quantity: d
                    .default_quantity
                    .map(|q| q.to_string())
                    .unwrap_or_default(),
                signa: d.default_signa.unwrap_or_default(),
                name: d.name,
                strength: d.strength,
            })
            .collect(),
        forms: DosageForm::ALL
            .iter()
            .map(|f| (f.code(), f.message_id()))
            .collect(),
        error: error_text(&tr, err),
    }))
}

#[derive(Deserialize, Default, Clone)]
pub struct RxForm {
    #[serde(default)]
    drug_id: String,
    #[serde(default)]
    drug_name: String,
    #[serde(default)]
    strength: String,
    #[serde(default)]
    dosage_form: String,
    #[serde(default)]
    quantity: String,
    #[serde(default)]
    quantity_unit: String,
    #[serde(default)]
    signa: String,
    #[serde(default)]
    dispensing: String,
}

pub async fn prescription_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<RxForm>,
) -> Result {
    let typed = f.clone();
    let new = NewLine {
        drug_id: f.drug_id.trim().parse().ok(),
        drug_name: f.drug_name,
        strength: f.strength,
        dosage_form: DosageForm::parse(f.dosage_form.trim()),
        quantity: match f.quantity.trim() {
            "" => None,
            q => Some(q.parse().unwrap_or(0)),
        },
        quantity_unit: f.quantity_unit,
        signa: f.signa,
        dispensing: Dispensing::parse(f.dispensing.trim()),
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = prescription::add_line(&mut tx, &ctx.user, &ctx.client, &head, &new).await?;
    if let Outcome::Invalid(e) = out {
        tx.rollback().await?;
        return match prescription_render(&state, &ctx, id, None, Some(typed), Some(e)).await? {
            Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
            None => Ok(not_found(&ctx)),
        };
    }
    if out == Outcome::Done {
        tx.commit().await?;
    }
    Ok(outcome_redirect(
        &headers,
        &ctx,
        id,
        "prescription",
        "rx_added",
        out,
    ))
}

#[derive(Deserialize)]
pub struct RxActForm {
    action: String,
    #[serde(default)]
    dispensing: String,
}

/// `POST /visits/{id}/prescription/{lid}`: `remove` a line, or with `lid` 0 `dispensing`.
pub async fn prescription_act(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, lid)): Path<(i64, i64)>,
    Form(f): Form<RxActForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let (out, ok) = match f.action.as_str() {
        "remove" => (
            prescription::remove_line(&mut tx, &ctx.user, &ctx.client, &head, lid).await?,
            "rx_removed",
        ),
        "dispensing" => match Dispensing::parse(f.dispensing.trim()) {
            Some(d) => (
                prescription::set_dispensing(&mut tx, &ctx.user, &ctx.client, &head, d).await?,
                "saved",
            ),
            None => (Outcome::Invalid("rx-error-dispensing"), ""),
        },
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    if out == Outcome::Done {
        tx.commit().await?;
    }
    Ok(outcome_redirect(
        &headers,
        &ctx,
        id,
        "prescription",
        ok,
        out,
    ))
}

// --- Plan and finalize --------------------------------------------------------------------

pub struct BlockerRow {
    pub message: &'static str,
    pub detail: String,
    /// Where it is solved: a step (code, label id); empty for the allergy form in the bar.
    pub step: &'static str,
    pub step_label: &'static str,
}

fn blocker_row(b: &Blocker) -> BlockerRow {
    let step = match b {
        Blocker::Consent(p) => super::visits::problem_step(p),
        Blocker::LateApproval => "finish",
        Blocker::AllergyNotAsked => "",
    };
    BlockerRow {
        message: b.message_id(),
        detail: b.detail(),
        step,
        step_label: super::visits::STEPS
            .iter()
            .find(|(code, _)| *code == step)
            .map_or("", |(_, label)| *label),
    }
}

#[derive(Template)]
#[template(path = "visit_finish.html")]
struct FinishPage {
    l: Layout,
    s: Shell,
    plan: String,
    plan_date: String,
    plan_errors: Vec<(&'static str, &'static str)>,
    blockers: Vec<BlockerRow>,
    /// Finalizing now would be a late correction (D-049, D-080).
    late: bool,
    first_saved: String,
    error: Option<String>,
    /// The latest finalized revision, whose summary can be printed (DOC-05).
    summary_revision: Option<i64>,
    /// Sick-leave start date range (D-087), ISO.
    sick_min: String,
    sick_max: String,
}

impl FinishPage {
    fn e(&self, field: &str) -> Option<&'static str> {
        self.plan_errors
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, m)| *m)
    }
}

fn iso(d: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

async fn finish_render(
    state: &AppState,
    ctx: &Ctx,
    id: i64,
    q: &MsgQuery,
    typed: Option<(String, String, catalogue::Errors)>,
) -> Result<Option<FinishPage>> {
    let now = OffsetDateTime::now_utc();
    let mut tx = state.db.begin().await?;
    let Some((head, s)) = shell(&mut tx, ctx, id, "finish", q.msg.as_deref()).await? else {
        return Ok(None);
    };
    let p = lifecycle::plan(&mut tx, head.revision_id).await?;
    let (blockers, late) = if head.is_draft() {
        (
            lifecycle::blockers(&mut tx, &head, true, now).await?,
            lifecycle::is_late(&mut tx, &head, now).await?,
        )
    } else {
        (vec![], false)
    };
    let first = lifecycle::first_saved(&mut tx, head.id).await?;
    let summary_revision = sqlx::query_scalar!(
        r#"SELECT id FROM visit_revision WHERE visit_id = $1 AND status <> 'draft'
           ORDER BY revision_no DESC LIMIT 1"#,
        head.id
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    let visit_date = super::local_date(head.visit_at);
    let (plan, plan_date, plan_errors) = typed.unwrap_or_else(|| {
        (
            p.next_visit_plan,
            p.next_visit_date.map(iso).unwrap_or_default(),
            vec![],
        )
    });
    Ok(Some(FinishPage {
        l: Layout::for_ctx(ctx),
        s,
        plan,
        plan_date,
        plan_errors,
        blockers: blockers.iter().map(blocker_row).collect(),
        late,
        first_saved: local_time_text(first),
        error: error_text(&ctx.tr(), q.err.as_deref()),
        summary_revision,
        sick_min: iso(visit_date),
        sick_max: iso(
            visit_date + time::Duration::days(crate::documents::SICK_LEAVE_MAX_START_OFFSET)
        ),
    }))
}

pub async fn finish_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    match finish_render(&state, &ctx, id, &q, None).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct PlanForm {
    #[serde(default)]
    next_visit_plan: String,
    #[serde(default)]
    next_visit_date: String,
}

pub async fn plan_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<PlanForm>,
) -> Result {
    let mut errors = vec![];
    let date = match f.next_visit_date.trim() {
        "" => None,
        d => {
            let parsed = parse_iso_date(d);
            if parsed.is_none() {
                errors.push(("next_visit_date", "visit-error-date"));
            }
            parsed
        }
    };
    let new = Plan {
        next_visit_plan: f.next_visit_plan.trim().to_owned(),
        next_visit_date: date,
    };
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = if errors.is_empty() {
        lifecycle::save_plan(&mut tx, &ctx.user, &ctx.client, &head, &new).await?
    } else {
        SaveOutcome::Invalid(errors)
    };
    match out {
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            let q = MsgQuery {
                msg: None,
                err: None,
            };
            let typed = (f.next_visit_plan, f.next_visit_date, errors);
            match finish_render(&state, &ctx, id, &q, Some(typed)).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(&ctx)),
            }
        }
        other => {
            tx.commit().await?;
            Ok(see_other(
                &headers,
                &step_url(id, "finish", outcome_code(&other)),
            ))
        }
    }
}

#[derive(Deserialize)]
pub struct FinalizeForm {
    /// The facility head's explicit confirmation for a late correction (D-049).
    #[serde(default)]
    approve_late: Option<String>,
}

pub async fn finalize(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<FinalizeForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = lifecycle::finalize(
        &mut tx,
        Some(&ctx.user),
        &ctx.client,
        &head,
        f.approve_late.is_some(),
        OffsetDateTime::now_utc(),
    )
    .await?;
    let msg = match out {
        FinalizeOutcome::Finalized => {
            tx.commit().await?;
            "locked"
        }
        FinalizeOutcome::NotDraft => "finalized",
        FinalizeOutcome::Blocked(_) => "blocked",
    };
    Ok(see_other(&headers, &step_url(id, "finish", msg)))
}

#[derive(Deserialize)]
pub struct AmendForm {
    #[serde(default)]
    reason: String,
}

pub async fn amend(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<AmendForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    match lifecycle::amend(&mut tx, &ctx.user, &ctx.client, id, &f.reason).await? {
        AmendOutcome::Started(_) => {
            tx.commit().await?;
            Ok(see_other(&headers, &step_url(id, "anamnesis", "amending")))
        }
        AmendOutcome::HasDraft => Ok(see_other(
            &headers,
            &err_url(id, "finish", "amend-error-draft"),
        )),
        AmendOutcome::InvalidReason => Ok(see_other(
            &headers,
            &err_url(id, "finish", "amend-error-reason"),
        )),
        AmendOutcome::NotFound => Ok(not_found(&ctx)),
    }
}

// --- Revision history and diff (MR-16) ------------------------------------------------------

pub struct RevRow {
    pub revision_no: i32,
    pub status_id: &'static str,
    pub reason: String,
    pub created: String,
    pub finalized: String,
    pub late: bool,
    pub approval: String,
}

#[derive(Template)]
#[template(path = "visit_revisions.html")]
struct RevisionsPage {
    l: Layout,
    s: Shell,
    rows: Vec<RevRow>,
}

pub async fn revisions_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, mut s)) = shell(&mut tx, &ctx, id, "finish", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    s.back = "revisions";
    let list = lifecycle::revisions(&mut tx, head.id).await?;
    tx.commit().await?;
    let tr = ctx.tr();
    let rows = list
        .into_iter()
        .map(|r| RevRow {
            revision_no: r.revision_no,
            status_id: r.status.message_id(),
            reason: r.amendment_reason.unwrap_or_default(),
            created: format!(
                "{} · {}",
                local_time_text(r.created_at),
                r.created_by.unwrap_or_default()
            ),
            finalized: match r.finalized_at {
                Some(at) => format!(
                    "{} · {}",
                    local_time_text(at),
                    r.finalized_by.unwrap_or_else(|| tr.t("fin-by-system"))
                ),
                None => String::new(),
            },
            late: r.is_late_correction,
            approval: match (r.approved_by, r.approved_at) {
                (Some(by), Some(at)) => format!("{by} · {}", local_time_text(at)),
                _ => String::new(),
            },
        })
        .collect();
    render(&RevisionsPage {
        l: Layout::for_ctx(&ctx),
        s,
        rows,
    })
}

pub struct FieldRow {
    pub section: &'static str,
    pub label: &'static str,
    pub suffix: String,
    pub value: String,
}

pub struct ChangeRow {
    pub section: &'static str,
    pub label: &'static str,
    pub suffix: String,
    pub old: String,
    pub new: String,
}

#[derive(Template)]
#[template(path = "visit_revision.html")]
struct RevisionPage {
    l: Layout,
    s: Shell,
    revision_no: i32,
    status_id: &'static str,
    reason: String,
    fields: Vec<FieldRow>,
    has_previous: bool,
    changes: Vec<ChangeRow>,
}

fn shown(tr: &crate::i18n::Tr, f: &lifecycle::SnapField) -> String {
    match f.value_msg {
        Some(m) => tr.t(m),
        None => f.value.clone(),
    }
}

/// `GET /visits/{id}/revisions/{no}`: the revision read-only, and what changed from the
/// previous one.
pub async fn revision_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, no)): Path<(i64, i32)>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((head, mut s)) = shell(&mut tx, &ctx, id, "finish", None).await? else {
        return Ok(not_found(&ctx));
    };
    s.back = "revisions";
    let list = lifecycle::revisions(&mut tx, head.id).await?;
    let Some(rev) = list.iter().find(|r| r.revision_no == no) else {
        return Ok(not_found(&ctx));
    };
    let locale: Locale = ctx.user.locale;
    let fields = lifecycle::snapshot(&mut tx, rev.id, locale).await?;
    let previous = match list.iter().find(|r| r.revision_no == no - 1) {
        Some(p) => Some(lifecycle::snapshot(&mut tx, p.id, locale).await?),
        None => None,
    };
    tx.commit().await?;
    let tr = ctx.tr();
    let changes = previous
        .as_ref()
        .map(|p| {
            lifecycle::diff(p, &fields)
                .into_iter()
                .map(|c| ChangeRow {
                    section: c.section,
                    label: c.label,
                    suffix: c.suffix,
                    old: c.old.as_ref().map(|f| shown(&tr, f)).unwrap_or_default(),
                    new: c.new.as_ref().map(|f| shown(&tr, f)).unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default();
    render(&RevisionPage {
        l: Layout::for_ctx(&ctx),
        s,
        revision_no: rev.revision_no,
        status_id: rev.status.message_id(),
        reason: rev.amendment_reason.clone().unwrap_or_default(),
        fields: fields
            .iter()
            .map(|f| FieldRow {
                section: f.section,
                label: f.label,
                suffix: f.suffix.clone(),
                value: shown(&tr, f),
            })
            .collect(),
        has_previous: previous.is_some(),
        changes,
    })
}
