//! Patient pages (PAT-01–09, PAT-12): search, registration, overview, edit, versions,
//! late-correction review, allergies, archive and merge.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;
use sqlx::PgConnection;
use time::Date;

use super::guard::{Ctx, see_other};
use super::{AppState, Layout, Result, error_page_tr, render};
use crate::i18n::Tr;
use crate::patients::allergies::{self, Alert, AllergyStatus};
use crate::patients::identity::{
    self, Identity, IdentityForm, Insurance, ParentRel, Pronoun, Sex, age_at, parse_iso_date,
    today_wib,
};
use crate::patients::search;
use crate::patients::{self as pt, ArchiveOutcome, Edit, EditKind, EditOutcome, ReviewOutcome};
use crate::settings;
use crate::visits::VisitStatus;

/// A date on screen, `20-12-2026`: the same form as the printed documents.
pub fn date_text(d: Date) -> String {
    crate::documents::dmy(d)
}

pub fn age_text(tr: &Tr, dob: Date, on: Date) -> String {
    let (y, m) = age_at(dob, on);
    if y >= 1 {
        tr.t1("age-years", "n", &y.to_string())
    } else {
        tr.t1("age-months", "n", &m.to_string())
    }
}

/// Label message id of an identity field (as named in `patient_version`).
pub fn field_label(name: &str) -> &'static str {
    match name {
        "nik" => "pt-nik",
        "parent_nik" => "pt-parent-nik",
        "parent_nik_relationship" | "parent_rel" => "pt-parent-rel",
        "bpjs_no" => "pt-bpjs-no",
        "bpjs_faskes_name" => "pt-bpjs-faskes",
        "pronoun" => "pt-pronoun",
        "full_name" => "pt-full-name",
        "sex" => "pt-sex",
        "insurance_status" | "insurance" => "pt-insurance",
        "dob" => "pt-dob",
        "age_years" => "pt-age-years",
        "dob_is_estimated" => "pt-dob-estimated",
        "occupation" => "pt-occupation",
        "addr_street" => "pt-addr-street",
        "addr_rt" => "pt-addr-rt",
        "addr_rw" => "pt-addr-rw",
        "addr_village_code" => "pt-addr-village",
        "addr_postal_code" => "pt-addr-postal",
        "head_of_family_name" => "pt-hof-name",
        "head_of_family_occupation" => "pt-hof-occupation",
        "phone" => "pt-phone",
        "emergency_name" => "pt-em-name",
        "emergency_relationship" => "pt-em-rel",
        "emergency_phone" => "pt-em-phone",
        "privacy_consent" => "pt-privacy-consent",
        _ => "pt-field",
    }
}

fn pronoun_label(tr: &Tr, code: &str) -> String {
    Pronoun::parse(code).map_or_else(String::new, |p| {
        format!("{} ({})", p.code(), tr.t(p.message_id()))
    })
}

/// Field errors of a form, translated on demand.
pub struct Errors {
    tr: Tr,
    list: Vec<(&'static str, &'static str)>,
}

impl Errors {
    pub fn new(tr: Tr, list: Vec<(&'static str, &'static str)>) -> Self {
        Self { tr, list }
    }

    pub fn get(&self, field: &str) -> String {
        self.list
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, m)| self.tr.t(m))
            .unwrap_or_default()
    }

    pub fn any(&self) -> bool {
        !self.list.is_empty()
    }
}

/// Options for the cascading region selects, with the chosen codes.
pub struct Regions {
    pub provinces: Vec<(String, String)>,
    pub regencies: Vec<(String, String)>,
    pub districts: Vec<(String, String)>,
    pub villages: Vec<(String, String)>,
}

async fn children(
    conn: &mut PgConnection,
    parent: Option<&str>,
) -> anyhow::Result<Vec<(String, String)>> {
    Ok(sqlx::query!(
        r#"SELECT code, name FROM region
           WHERE ($1::text IS NULL AND level = 'province') OR parent_code = $1
           ORDER BY name"#,
        parent
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|r| (r.code, r.name))
    .collect())
}

async fn regions_for(conn: &mut PgConnection, f: &IdentityForm) -> anyhow::Result<Regions> {
    let nonempty = |s: &str| Some(s.trim().to_owned()).filter(|s| !s.is_empty());
    let (p, r, d) = (
        nonempty(&f.province),
        nonempty(&f.regency),
        nonempty(&f.district),
    );
    Ok(Regions {
        provinces: children(conn, None).await?,
        regencies: match &p {
            Some(p) => children(conn, Some(p)).await?,
            None => vec![],
        },
        districts: match &r {
            Some(r) => children(conn, Some(r)).await?,
            None => vec![],
        },
        villages: match &d {
            Some(d) => children(conn, Some(d)).await?,
            None => vec![],
        },
    })
}

#[derive(Template)]
#[template(path = "region_options.html")]
struct RegionOptions {
    l: Layout,
    options: Vec<(String, String)>,
    /// Lower selects to empty (out-of-band).
    reset: Vec<&'static str>,
}

#[derive(Deserialize)]
pub struct RegionQuery {
    #[serde(default)]
    province: String,
    #[serde(default)]
    regency: String,
    #[serde(default)]
    district: String,
}

/// `GET /regions/{level}`: options of one level for the chosen parent (htmx).
pub async fn region_options(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(level): Path<String>,
    Query(q): Query<RegionQuery>,
) -> Result {
    let (parent, reset): (&str, Vec<&'static str>) = match level.as_str() {
        "regency" => (&q.province, vec!["district", "village"]),
        "district" => (&q.regency, vec!["village"]),
        "village" => (&q.district, vec![]),
        _ => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    };
    let mut conn = state.db.acquire().await?;
    let options = if parent.is_empty() {
        vec![]
    } else {
        children(&mut conn, Some(parent)).await?
    };
    render(&RegionOptions {
        l: Layout::for_ctx(&ctx),
        options,
        reset,
    })
}

pub struct HitRow {
    pub id: i64,
    pub patient_no: String,
    pub name: String,
    pub dob: String,
    pub age: String,
    pub estimated: bool,
    pub sex_id: &'static str,
    pub insurance_id: &'static str,
    pub needs_completion: bool,
    pub archived: bool,
}

fn hit_rows(tr: &Tr, hits: Vec<search::Hit>) -> Vec<HitRow> {
    let today = today_wib();
    hits.into_iter()
        .map(|h| HitRow {
            id: h.id,
            name: match h.pronoun {
                Some(p) => format!("{} {}", p.code(), h.full_name),
                None => h.full_name,
            },
            patient_no: h.patient_no,
            dob: h.dob.map(date_text).unwrap_or_default(),
            age: h.dob.map(|d| age_text(tr, d, today)).unwrap_or_default(),
            estimated: h.dob_is_estimated,
            sex_id: h.sex.map_or("", Sex::message_id),
            insurance_id: h.insurance.map_or("", Insurance::message_id),
            needs_completion: h.needs_completion,
            archived: h.archived,
        })
        .collect()
}

#[derive(Template)]
#[template(path = "patients.html")]
struct PatientsPage {
    l: Layout,
    q: String,
    archived: bool,
    is_admin: bool,
    hits: Vec<HitRow>,
}

#[derive(Template)]
#[template(path = "patient_results.html")]
struct ResultsPartial {
    l: Layout,
    q: String,
    hits: Vec<HitRow>,
}

#[derive(Default, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    archived: Option<String>,
}

async fn run_search(state: &AppState, ctx: &Ctx, q: &SearchQuery) -> anyhow::Result<Vec<HitRow>> {
    let mut conn = state.db.acquire().await?;
    // Archived patients are listed for Admin only (D-030).
    let archived = q.archived.is_some() && ctx.user.is_admin();
    let hits = search::search(&mut conn, &state.keys, &q.q, archived).await?;
    Ok(hit_rows(&ctx.tr(), hits))
}

/// `GET /patients`: the search page with the most recent patients.
pub async fn list(State(state): State<AppState>, ctx: Ctx) -> Result {
    search_page(&state, &ctx, SearchQuery::default()).await
}

/// `POST /patients/search`: the search page with results (without JavaScript).
pub async fn search(State(state): State<AppState>, ctx: Ctx, Form(q): Form<SearchQuery>) -> Result {
    search_page(&state, &ctx, q).await
}

async fn search_page(state: &AppState, ctx: &Ctx, q: SearchQuery) -> Result {
    let hits = run_search(state, ctx, &q).await?;
    render(&PatientsPage {
        l: Layout::for_ctx(ctx),
        archived: q.archived.is_some(),
        is_admin: ctx.user.is_admin(),
        q: q.q,
        hits,
    })
}

/// `POST /patients/results`: the result list only (htmx live search).
pub async fn results(
    State(state): State<AppState>,
    ctx: Ctx,
    Form(q): Form<SearchQuery>,
) -> Result {
    let hits = run_search(&state, &ctx, &q).await?;
    render(&ResultsPartial {
        l: Layout::for_ctx(&ctx),
        q: q.q,
        hits,
    })
}

pub struct DupRow {
    pub id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub reasons: Vec<&'static str>,
    pub archived: bool,
}

#[derive(Template)]
#[template(path = "patient_form.html")]
struct FormPage {
    l: Layout,
    editing: bool,
    action: String,
    title_id: &'static str,
    f: IdentityForm,
    errors: Errors,
    regions: Regions,
    duplicates: Vec<DupRow>,
    privacy: PrivacyText,
    consent: bool,
    // Edit only.
    patient_no: String,
    base_version_id: i64,
    kind: String,
    reason: String,
    is_admin: bool,
    late: bool,
    self_approve: bool,
    outcome: String,
    pronouns: Vec<(&'static str, &'static str)>,
}

impl FormPage {
    /// Where "cancel" leads: the patient, or the search when registering.
    fn back(&self) -> &str {
        self.action.strip_suffix("/edit").unwrap_or("/patients")
    }

    fn e(&self, field: &str) -> String {
        self.errors.get(field)
    }
}

/// The privacy notice (PAT-04, D-040): draft text, approved by the dentist before go-live.
pub struct PrivacyText {
    pub version: String,
    pub contact: String,
}

async fn privacy_text(conn: &mut PgConnection) -> anyhow::Result<PrivacyText> {
    let s = settings::get(conn).await?;
    let f = s.form;
    let contact = [
        f.practice_name,
        f.practice_address,
        f.practice_city,
        f.practice_mobile_phone,
        f.email,
    ]
    .into_iter()
    .filter(|x| !x.is_empty())
    .collect::<Vec<_>>()
    .join(", ");
    Ok(PrivacyText {
        version: s.privacy_notice_version,
        contact,
    })
}

fn pronoun_options() -> Vec<(&'static str, &'static str)> {
    Pronoun::ALL
        .iter()
        .map(|p| (p.code(), p.message_id()))
        .collect()
}

struct FormState {
    f: IdentityForm,
    errors: Vec<(&'static str, &'static str)>,
    duplicates: Vec<DupRow>,
    consent: bool,
}

async fn new_form(state: &AppState, ctx: &Ctx, s: FormState) -> Result {
    let mut conn = state.db.acquire().await?;
    let regions = regions_for(&mut conn, &s.f).await?;
    let privacy = privacy_text(&mut conn).await?;
    render(&FormPage {
        l: Layout::for_ctx(ctx),
        editing: false,
        action: "/patients".into(),
        title_id: "pt-new-title",
        f: s.f,
        errors: Errors {
            tr: ctx.tr(),
            list: s.errors,
        },
        regions,
        duplicates: s.duplicates,
        privacy,
        consent: s.consent,
        patient_no: String::new(),
        base_version_id: 0,
        kind: String::new(),
        reason: String::new(),
        is_admin: ctx.user.is_admin(),
        late: false,
        self_approve: false,
        outcome: String::new(),
        pronouns: pronoun_options(),
    })
}

pub async fn new_page(State(state): State<AppState>, ctx: Ctx) -> Result {
    new_form(
        &state,
        &ctx,
        FormState {
            f: IdentityForm::default(),
            errors: vec![],
            duplicates: vec![],
            consent: false,
        },
    )
    .await
}

#[derive(Deserialize)]
pub struct NewPatientForm {
    #[serde(flatten)]
    f: IdentityForm,
    privacy_consent: Option<String>,
    not_duplicate: Option<String>,
}

fn dup_rows(d: Vec<pt::Duplicate>) -> Vec<DupRow> {
    d.into_iter()
        .map(|d| DupRow {
            id: d.patient_id,
            patient_no: d.patient_no,
            full_name: d.full_name,
            reasons: d.reasons.iter().map(|r| r.message_id()).collect(),
            archived: d.archived,
        })
        .collect()
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(form): Form<NewPatientForm>,
) -> Result {
    let consent = form.privacy_consent.is_some();
    let mut errors = match form.f.validate(today_wib()) {
        Ok(_) => vec![],
        Err(e) => e,
    };
    if !consent {
        errors.push(("privacy_consent", "err-consent"));
    }
    let identity = match form.f.validate(today_wib()) {
        Ok(i) if errors.is_empty() => i,
        _ => {
            return new_form(
                &state,
                &ctx,
                FormState {
                    f: form.f,
                    errors,
                    duplicates: vec![],
                    consent,
                },
            )
            .await;
        }
    };
    let mut tx = state.db.begin().await?;
    let dups = pt::find_duplicates(&mut tx, &state.keys, &identity, None).await?;
    if !dups.is_empty() && form.not_duplicate.is_none() {
        tx.rollback().await?;
        return new_form(
            &state,
            &ctx,
            FormState {
                f: form.f,
                errors: vec![],
                duplicates: dup_rows(dups),
                consent,
            },
        )
        .await;
    }
    let (id, _) = pt::create(&mut tx, &state.keys, &ctx.user, &ctx.client, &identity).await?;
    tx.commit().await?;
    Ok(see_other(&headers, &format!("/patients/{id}?msg=created")))
}

/// Identity rows for display: `(label id, value)`.
fn identity_rows(tr: &Tr, f: &IdentityForm, region: &[String]) -> Vec<(&'static str, String)> {
    let mut rows: Vec<(&'static str, String)> = vec![];
    let today = today_wib();
    if !f.nik.is_empty() {
        rows.push(("pt-nik", f.nik.clone()));
    }
    if !f.parent_nik.is_empty() {
        let rel = ParentRel::parse(&f.parent_rel)
            .map(|r| tr.t(r.message_id()))
            .unwrap_or_default();
        rows.push(("pt-parent-nik", format!("{} ({rel})", f.parent_nik)));
    }
    if f.nik.is_empty() && f.parent_nik.is_empty() {
        rows.push(("pt-nik", String::new()));
    }
    rows.push(("pt-bpjs-no", f.bpjs_no.clone()));
    if !f.bpjs_faskes_name.is_empty() {
        rows.push(("pt-bpjs-faskes", f.bpjs_faskes_name.clone()));
    }
    rows.push((
        "pt-sex",
        Sex::parse(&f.sex)
            .map(|s| tr.t(s.message_id()))
            .unwrap_or_default(),
    ));
    rows.push((
        "pt-insurance",
        Insurance::parse(&f.insurance)
            .map(|i| tr.t(i.message_id()))
            .unwrap_or_default(),
    ));
    let dob = parse_iso_date(&f.dob).map(|d| {
        let est = if f.dob_is_estimated.is_some() {
            "≈ "
        } else {
            ""
        };
        format!("{est}{} ({})", date_text(d), age_text(tr, d, today))
    });
    rows.push(("pt-dob", dob.unwrap_or_default()));
    rows.push(("pt-occupation", f.occupation.clone()));
    let mut addr = f.addr_street.clone();
    if !f.addr_rt.is_empty() || !f.addr_rw.is_empty() {
        addr.push_str(&format!(
            ", {} {} / {} {}",
            tr.t("pt-addr-rt"),
            f.addr_rt,
            tr.t("pt-addr-rw"),
            f.addr_rw
        ));
    }
    for r in region {
        addr.push_str(", ");
        addr.push_str(r);
    }
    if !f.addr_postal_code.is_empty() {
        addr.push_str(&format!(" {}", f.addr_postal_code));
    }
    rows.push(("pt-address", addr));
    rows.push(("pt-phone", f.phone.clone()));
    rows.push(("pt-hof-name", f.head_of_family_name.clone()));
    rows.push(("pt-hof-occupation", f.head_of_family_occupation.clone()));
    let em = if f.emergency_name.is_empty() {
        String::new()
    } else {
        format!(
            "{} ({}), {}",
            f.emergency_name, f.emergency_relationship, f.emergency_phone
        )
    };
    rows.push(("pt-emergency", em));
    rows
}

pub struct AllergyRow {
    pub id: i64,
    pub allergen: String,
    pub reaction: String,
    pub notes: String,
    pub since: String,
}

#[derive(Template)]
#[template(path = "patient.html")]
struct PatientPage {
    l: Layout,
    id: i64,
    patient_no: String,
    name: String,
    /// Sex, age and insurance, for the patient bar.
    summary: Vec<String>,
    alert: Alert,
    alert_status: String,
    rows: Vec<(&'static str, String)>,
    needs_completion: bool,
    archived: bool,
    archive_reason: String,
    merged_into: Option<(i64, String)>,
    consent: String,
    pending: Vec<pt::CorrectionRequest>,
    is_admin: bool,
    allergies: Vec<AllergyRow>,
    insurance: String,
    msg: String,
    msg_ok: bool,
    /// Admin: the patient's visits (no, date, status id, primary diagnosis).
    visits: Vec<VisitLine>,
    /// Admin: the attachments block (rendered partial).
    attachments: String,
    /// Admin: deposit balance and amount due (BIL-05), as text.
    deposit: String,
    outstanding: String,
    /// Admin: the patient's printed documents (M5).
    docs: Vec<super::documents::DocRow>,
}

impl PatientPage {
    /// The newest visit still open: continuing it is the page's main action.
    fn draft(&self) -> Option<&VisitLine> {
        self.visits.iter().find(|v| v.is_draft())
    }
}

pub struct VisitLine {
    pub id: i64,
    pub visit_no: i64,
    pub date: String,
    pub status_id: &'static str,
    /// Primary diagnosis: ICD-10 code and label, both empty without one.
    pub code: String,
    pub diagnosis: String,
}

impl VisitLine {
    pub fn is_draft(&self) -> bool {
        self.status_id == VisitStatus::Draft.message_id()
    }
}

#[derive(Deserialize)]
pub struct MsgQuery {
    msg: Option<String>,
}

/// Outcome messages passed in the redirect: `(message id, is success)`.
fn outcome_message(code: &str) -> Option<(&'static str, bool)> {
    Some(match code {
        "created" => ("pt-msg-created", true),
        "saved" => ("pt-msg-saved", true),
        "pending" => ("pt-msg-pending", true),
        "unchanged" => ("pt-msg-unchanged", true),
        "archived" => ("pt-msg-archived", true),
        "restored" => ("pt-msg-restored", true),
        "merged" => ("pt-msg-merged", true),
        "merge_conflict" => ("pt-msg-merge-conflict", false),
        "merge_target" => ("pt-msg-merge-target", false),
        "reason" => ("pt-msg-reason-required", false),
        "allergy_saved" => ("pt-msg-allergy-saved", true),
        "allergy_invalid" => ("pt-msg-allergy-invalid", false),
        "allergy_active" => ("pt-msg-allergy-active", false),
        "queued" => ("queue-msg-added", true),
        "already_queued" => ("queue-msg-already", false),
        _ => return None,
    })
}

pub async fn overview(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let tr = ctx.tr();
    let mut tx = state.db.begin().await?;
    let Some(p) = pt::by_id(&mut tx, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    };
    if p.archived_at.is_some() && !ctx.user.is_admin() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    }
    let v = pt::load_version(&mut tx, &state.keys, p.current_version_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("patient {id} has no current version"))?;
    let region = if v.form.addr_village_code.is_empty() {
        vec![]
    } else {
        pt::region_path(&mut tx, &v.form.addr_village_code).await?
    };
    let alert = allergies::alert(&mut tx, id).await?;
    let allergy_list = if ctx.user.is_admin() {
        allergies::active(&mut tx, id).await?
    } else {
        vec![]
    };
    let pending = pt::pending_corrections(&mut tx, Some(id)).await?;
    let (visit_lines, attachments) = if ctx.user.is_admin() {
        let lines = crate::visits::list_for_patient(&mut tx, id)
            .await?
            .into_iter()
            .map(|v| VisitLine {
                id: v.id,
                visit_no: v.visit_no,
                date: date_text(super::local_date(v.visit_at)),
                status_id: v.status.message_id(),
                diagnosis: match ctx.user.locale {
                    crate::i18n::Locale::Id => v.primary_label_id.or(v.primary_title_en),
                    crate::i18n::Locale::En => v.primary_title_en,
                }
                .unwrap_or_default(),
                code: v.primary_code.unwrap_or_default(),
            })
            .collect();
        let list = super::attachments::AttachmentList::load(&mut tx, &ctx, id, None, None).await?;
        (lines, super::attachments::render_list(&list)?)
    } else {
        (vec![], String::new())
    };
    let (deposit, outstanding) = if ctx.user.is_admin() {
        super::billing::balances(&mut tx, id, ctx.user.locale).await?
    } else {
        (String::new(), String::new())
    };
    let docs = if ctx.user.is_admin() {
        super::documents::for_patient(&mut tx, &tr, id).await?
    } else {
        vec![]
    };
    pt::record_view(&mut tx, &ctx.user, &ctx.client, id, "patient", Some(id)).await?;
    tx.commit().await?;

    let (msg, msg_ok) = q
        .msg
        .as_deref()
        .and_then(outcome_message)
        .map_or((String::new(), true), |(m, ok)| (tr.t(m), ok));
    let name = format!(
        "{} {}",
        Pronoun::parse(&v.form.pronoun).map_or("", Pronoun::code),
        v.form.full_name
    )
    .trim()
    .to_owned();
    let consent = match (p.privacy_consent_at, &p.privacy_notice_version) {
        (Some(at), Some(ver)) => tr.t1(
            "pt-consent-given",
            "detail",
            &format!("{} · {ver}", date_text(super::local_date(at))),
        ),
        _ => tr.t("pt-consent-missing"),
    };
    let summary = [
        Sex::parse(&v.form.sex).map(|s| tr.t(s.message_id())),
        parse_iso_date(&v.form.dob).map(|d| age_text(&tr, d, today_wib())),
        Insurance::parse(&v.form.insurance).map(|i| tr.t(i.message_id())),
    ]
    .into_iter()
    .flatten()
    .collect();
    render(&PatientPage {
        id,
        summary,
        alert_status: tr.t(alert.message_id()),
        rows: identity_rows(&tr, &v.form, &region),
        l: Layout::for_ctx(&ctx),
        patient_no: p.patient_no,
        name,
        alert,
        needs_completion: p.needs_completion,
        archived: p.archived_at.is_some(),
        archive_reason: p.archive_reason.unwrap_or_default(),
        deposit,
        outstanding,
        merged_into: p.merged_into_id.zip(p.merged_into_no),
        consent,
        pending,
        is_admin: ctx.user.is_admin(),
        allergies: allergy_list
            .into_iter()
            .map(|a| AllergyRow {
                id: a.id,
                allergen: a.allergen,
                reaction: a.reaction.unwrap_or_default(),
                notes: a.notes.unwrap_or_default(),
                since: date_text(super::local_date(a.created_at)),
            })
            .collect(),
        insurance: v.form.insurance,
        msg,
        msg_ok,
        visits: visit_lines,
        attachments,
        docs,
    })
}

struct EditState {
    f: IdentityForm,
    errors: Vec<(&'static str, &'static str)>,
    base_version_id: i64,
    kind: String,
    reason: String,
    self_approve: bool,
    outcome: Option<&'static str>,
}

async fn edit_form(state: &AppState, ctx: &Ctx, id: i64, s: EditState) -> Result {
    let tr = ctx.tr();
    let mut conn = state.db.acquire().await?;
    let Some(p) = pt::by_id(&mut conn, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    };
    if p.archived_at.is_some() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    }
    let late = time::OffsetDateTime::now_utc() - p.created_at
        > time::Duration::hours(pt::CORRECTION_WINDOW_HOURS);
    let regions = regions_for(&mut conn, &s.f).await?;
    let privacy = privacy_text(&mut conn).await?;
    render(&FormPage {
        l: Layout::for_ctx(ctx),
        editing: true,
        action: format!("/patients/{id}/edit"),
        title_id: "pt-edit-title",
        f: s.f,
        errors: Errors { tr, list: s.errors },
        regions,
        duplicates: vec![],
        privacy,
        consent: true,
        patient_no: p.patient_no,
        base_version_id: s.base_version_id,
        kind: s.kind,
        reason: s.reason,
        is_admin: ctx.user.is_admin(),
        late,
        self_approve: s.self_approve,
        outcome: s.outcome.map(|m| ctx.tr().t(m)).unwrap_or_default(),
        pronouns: pronoun_options(),
    })
}

pub async fn edit_page(State(state): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(p) = pt::by_id(&mut tx, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let v = pt::load_version(&mut tx, &state.keys, p.current_version_id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("patient {id} has no current version"))?;
    pt::record_view(
        &mut tx,
        &ctx.user,
        &ctx.client,
        id,
        "patient_version",
        Some(v.id),
    )
    .await?;
    tx.commit().await?;
    edit_form(
        &state,
        &ctx,
        id,
        EditState {
            f: v.form,
            errors: vec![],
            base_version_id: v.id,
            kind: "update".into(),
            reason: String::new(),
            self_approve: false,
            outcome: None,
        },
    )
    .await
}

#[derive(Deserialize)]
pub struct EditForm {
    #[serde(flatten)]
    f: IdentityForm,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    base_version_id: String,
    self_approve: Option<String>,
}

pub async fn edit_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(form): Form<EditForm>,
) -> Result {
    let kind = match form.kind.as_str() {
        "update" => EditKind::Update,
        "correction" => EditKind::Correction,
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    let Ok(base_version_id) = form.base_version_id.parse::<i64>() else {
        return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr()));
    };
    let again = |errors, outcome| EditState {
        f: form.f.clone(),
        errors,
        base_version_id,
        kind: form.kind.clone(),
        reason: form.reason.clone(),
        self_approve: form.self_approve.is_some(),
        outcome,
    };
    let identity: Identity = match form.f.validate(today_wib()) {
        Ok(i) => i,
        Err(errors) => return edit_form(&state, &ctx, id, again(errors, None)).await,
    };
    let mut tx = state.db.begin().await?;
    let out = pt::edit(
        &mut tx,
        &state.keys,
        &ctx.user,
        &ctx.client,
        id,
        Edit {
            kind,
            reason: Some(&form.reason),
            base_version_id,
            identity: &identity,
            self_approve: form.self_approve.is_some(),
        },
    )
    .await?;
    let redirect = |code: &str| Ok(see_other(&headers, &format!("/patients/{id}?msg={code}")));
    match out {
        EditOutcome::Saved { .. } => {
            tx.commit().await?;
            redirect("saved")
        }
        EditOutcome::Pending { .. } => {
            tx.commit().await?;
            redirect("pending")
        }
        EditOutcome::Unchanged => redirect("unchanged"),
        EditOutcome::NotFound | EditOutcome::Archived => {
            Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()))
        }
        EditOutcome::NeedsReason => {
            edit_form(
                &state,
                &ctx,
                id,
                again(vec![("reason", "err-required")], None),
            )
            .await
        }
        EditOutcome::NeedsSelfApproval => {
            edit_form(
                &state,
                &ctx,
                id,
                again(vec![("self_approve", "err-self-approve")], None),
            )
            .await
        }
        EditOutcome::Stale => {
            edit_form(&state, &ctx, id, again(vec![], Some("pt-edit-stale"))).await
        }
        EditOutcome::PendingExists => {
            edit_form(
                &state,
                &ctx,
                id,
                again(vec![], Some("pt-edit-pending-exists")),
            )
            .await
        }
    }
}

pub struct VersionRow {
    pub id: i64,
    pub version_no: i32,
    pub kind_id: &'static str,
    pub late: bool,
    pub at: String,
    pub by: String,
    pub approved_by: String,
    pub reason: String,
}

#[derive(Template)]
#[template(path = "patient_versions.html")]
struct VersionsPage {
    l: Layout,
    id: i64,
    patient_no: String,
    versions: Vec<VersionRow>,
}

pub async fn versions(State(state): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Result {
    let mut conn = state.db.acquire().await?;
    let Some(p) = pt::by_id(&mut conn, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let versions = pt::versions(&mut conn, id)
        .await?
        .into_iter()
        .map(|v| VersionRow {
            id: v.id,
            version_no: v.version_no,
            kind_id: v.kind.message_id(),
            late: v.is_late_correction,
            at: super::local_time_text(v.created_at),
            by: v.created_by_name.unwrap_or_default(),
            approved_by: v.approved_by_name.unwrap_or_default(),
            reason: v.reason.unwrap_or_default(),
        })
        .collect();
    render(&VersionsPage {
        l: Layout::for_ctx(&ctx),
        id,
        patient_no: p.patient_no,
        versions,
    })
}

#[derive(Template)]
#[template(path = "patient_version.html")]
struct VersionPage {
    l: Layout,
    id: i64,
    patient_no: String,
    version_no: i32,
    kind_id: &'static str,
    at: String,
    name: String,
    rows: Vec<(&'static str, String)>,
}

pub async fn version(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, vid)): Path<(i64, i64)>,
) -> Result {
    let tr = ctx.tr();
    let mut tx = state.db.begin().await?;
    let p = pt::by_id(&mut tx, id).await?;
    let v = pt::load_version(&mut tx, &state.keys, vid).await?;
    let (Some(p), Some(v)) = (p, v) else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    };
    if v.patient_id != id {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    }
    let region = if v.form.addr_village_code.is_empty() {
        vec![]
    } else {
        pt::region_path(&mut tx, &v.form.addr_village_code).await?
    };
    pt::record_view(
        &mut tx,
        &ctx.user,
        &ctx.client,
        id,
        "patient_version",
        Some(vid),
    )
    .await?;
    tx.commit().await?;
    render(&VersionPage {
        id,
        patient_no: p.patient_no,
        version_no: v.version_no,
        kind_id: v.kind.message_id(),
        at: super::local_time_text(v.created_at),
        name: format!("{} {}", v.form.pronoun, v.form.full_name)
            .trim()
            .to_owned(),
        rows: identity_rows(&tr, &v.form, &region),
        l: Layout::for_ctx(&ctx),
    })
}

pub struct CorrectionRow {
    pub id: i64,
    pub patient_id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub fields: Vec<&'static str>,
    pub reason: String,
    pub at: String,
    pub by: String,
}

#[derive(Template)]
#[template(path = "corrections.html")]
struct CorrectionsPage {
    l: Layout,
    rows: Vec<CorrectionRow>,
    msg: String,
}

#[derive(Deserialize)]
pub struct CorrectionsQuery {
    msg: Option<String>,
}

pub async fn corrections(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<CorrectionsQuery>,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let rows = pt::pending_corrections(&mut conn, None)
        .await?
        .into_iter()
        .map(|r| CorrectionRow {
            id: r.id,
            patient_id: r.patient_id,
            patient_no: r.patient_no,
            full_name: r.full_name,
            fields: r.changed_fields.iter().map(|f| field_label(f)).collect(),
            reason: r.reason,
            at: super::local_time_text(r.requested_at),
            by: r.requested_by_name,
        })
        .collect();
    let msg = match q.msg.as_deref() {
        Some("approved") => ctx.tr().t("corr-msg-approved"),
        Some("rejected") => ctx.tr().t("corr-msg-rejected"),
        Some("stale") => ctx.tr().t("corr-msg-stale"),
        _ => String::new(),
    };
    render(&CorrectionsPage {
        l: Layout::for_ctx(&ctx),
        rows,
        msg,
    })
}

#[derive(Template)]
#[template(path = "correction.html")]
struct CorrectionPage {
    l: Layout,
    id: i64,
    patient_id: i64,
    patient_no: String,
    reason: String,
    by: String,
    at: String,
    /// `(label id, current, proposed)`.
    changes: Vec<(&'static str, String, String)>,
    stale: bool,
}

pub async fn correction(State(state): State<AppState>, ctx: Ctx, Path(rid): Path<i64>) -> Result {
    let tr = ctx.tr();
    let mut tx = state.db.begin().await?;
    let Some(r) = sqlx::query!(
        r#"SELECT r.patient_id, r.based_on_version_id, r.proposed_enc, r.reason, r.requested_at,
                  u.display_name, p.patient_no, p.current_version_id AS "current!"
           FROM patient_correction_request r
           JOIN app_user u ON u.id = r.requested_by
           JOIN patient p ON p.id = r.patient_id
           WHERE r.id = $1 AND r.status = 'pending'"#,
        rid
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, tr));
    };
    let current = pt::load_version(&mut tx, &state.keys, r.current)
        .await?
        .ok_or_else(|| anyhow::anyhow!("current version missing"))?;
    let json = state
        .keys
        .decrypt("patient_correction_request.proposed_enc", &r.proposed_enc)
        .map_err(|e| anyhow::anyhow!("proposed_enc: {e}"))?;
    let proposed: Identity = serde_json::from_str(&json)?;
    let proposed = IdentityForm::from_identity(&proposed);
    let value = |f: &IdentityForm, name: &str| -> String {
        match name {
            "nik" => f.nik.clone(),
            "parent_nik" => f.parent_nik.clone(),
            "parent_nik_relationship" => ParentRel::parse(&f.parent_rel)
                .map(|r| tr.t(r.message_id()))
                .unwrap_or_default(),
            "bpjs_no" => f.bpjs_no.clone(),
            "bpjs_faskes_name" => f.bpjs_faskes_name.clone(),
            "pronoun" => pronoun_label(&tr, &f.pronoun),
            "full_name" => f.full_name.clone(),
            "sex" => Sex::parse(&f.sex)
                .map(|s| tr.t(s.message_id()))
                .unwrap_or_default(),
            "insurance_status" => f.insurance.clone(),
            "dob" => parse_iso_date(&f.dob).map(date_text).unwrap_or_default(),
            "dob_is_estimated" => tr.t(if f.dob_is_estimated.is_some() {
                "yes"
            } else {
                "no"
            }),
            "occupation" => f.occupation.clone(),
            "addr_street" => f.addr_street.clone(),
            "addr_rt" => f.addr_rt.clone(),
            "addr_rw" => f.addr_rw.clone(),
            "addr_village_code" => f.addr_village_code.clone(),
            "addr_postal_code" => f.addr_postal_code.clone(),
            "head_of_family_name" => f.head_of_family_name.clone(),
            "head_of_family_occupation" => f.head_of_family_occupation.clone(),
            "phone" => f.phone.clone(),
            "emergency_name" => f.emergency_name.clone(),
            "emergency_relationship" => f.emergency_relationship.clone(),
            "emergency_phone" => f.emergency_phone.clone(),
            _ => String::new(),
        }
    };
    let changes = identity::changed_fields(&current.form, &proposed)
        .into_iter()
        .map(|name| {
            (
                field_label(&name),
                value(&current.form, &name),
                value(&proposed, &name),
            )
        })
        .collect();
    pt::record_view(
        &mut tx,
        &ctx.user,
        &ctx.client,
        r.patient_id,
        "patient_correction_request",
        Some(rid),
    )
    .await?;
    tx.commit().await?;
    render(&CorrectionPage {
        l: Layout::for_ctx(&ctx),
        id: rid,
        patient_id: r.patient_id,
        patient_no: r.patient_no,
        reason: r.reason,
        by: r.display_name,
        at: super::local_time_text(r.requested_at),
        changes,
        stale: r.current != r.based_on_version_id,
    })
}

#[derive(Deserialize)]
pub struct DecisionForm {
    decision: String,
}

pub async fn decide_correction(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(rid): Path<i64>,
    Form(f): Form<DecisionForm>,
) -> Result {
    let approve = match f.decision.as_str() {
        "approve" => true,
        "reject" => false,
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    let mut tx = state.db.begin().await?;
    let out =
        pt::review_correction(&mut tx, &state.keys, &ctx.user, &ctx.client, rid, approve).await?;
    let code = match out {
        ReviewOutcome::Approved { .. } => "approved",
        ReviewOutcome::Rejected => "rejected",
        ReviewOutcome::Stale => "stale",
        ReviewOutcome::NotPending => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    };
    tx.commit().await?;
    Ok(see_other(&headers, &format!("/corrections?msg={code}")))
}

#[derive(Deserialize)]
pub struct AllergyForm {
    #[serde(default)]
    allergen: String,
    #[serde(default)]
    reaction: String,
    #[serde(default)]
    notes: String,
    /// Sent from a visit step: return there (D-091).
    #[serde(default)]
    visit: Option<i64>,
    #[serde(default)]
    step: Option<String>,
}

/// Where an allergy action returns: the visit step it was sent from when that visit
/// belongs to the patient and the step is known, else the patient page.
async fn allergy_back(
    conn: &mut sqlx::PgConnection,
    patient_id: i64,
    visit: Option<i64>,
    step: Option<&str>,
    code: &str,
) -> anyhow::Result<String> {
    if let (Some(v), Some(step)) = (visit, step)
        && let Some((code_step, _)) = super::visits::STEPS.iter().find(|(c, _)| *c == step)
        && crate::visits::head(conn, v)
            .await?
            .is_some_and(|h| h.patient_id == patient_id)
    {
        return Ok(format!("/visits/{v}/{code_step}?msg={code}"));
    }
    Ok(format!("/patients/{patient_id}?msg={code}"))
}

fn opt_text(s: &str, max: usize) -> Option<Option<String>> {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        None
    } else {
        Some(Some(t).filter(|t| !t.is_empty()))
    }
}

pub async fn allergy_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<AllergyForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let (Some(Some(allergen)), Some(reaction), Some(notes)) = (
        opt_text(&f.allergen, 200),
        opt_text(&f.reaction, 500),
        opt_text(&f.notes, 1000),
    ) else {
        let to = allergy_back(&mut tx, id, f.visit, f.step.as_deref(), "allergy_invalid").await?;
        return Ok(see_other(&headers, &to));
    };
    if pt::by_id(&mut tx, id).await?.is_none() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    }
    allergies::add(
        &mut tx,
        &ctx.user,
        &ctx.client,
        id,
        &allergen,
        reaction.as_deref(),
        notes.as_deref(),
    )
    .await?;
    let to = allergy_back(&mut tx, id, f.visit, f.step.as_deref(), "allergy_saved").await?;
    tx.commit().await?;
    Ok(see_other(&headers, &to))
}

#[derive(Deserialize)]
pub struct ReasonForm {
    #[serde(default)]
    reason: String,
}

pub async fn allergy_end(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, aid)): Path<(i64, i64)>,
    Form(f): Form<ReasonForm>,
) -> Result {
    let back = |code: &str| Ok(see_other(&headers, &format!("/patients/{id}?msg={code}")));
    let Some(Some(reason)) = opt_text(&f.reason, 500) else {
        return back("reason");
    };
    let mut tx = state.db.begin().await?;
    if !allergies::end(&mut tx, &ctx.user, &ctx.client, id, aid, &reason).await? {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    }
    tx.commit().await?;
    back("allergy_saved")
}

#[derive(Deserialize)]
pub struct StatusForm {
    status: String,
    #[serde(default)]
    visit: Option<i64>,
    #[serde(default)]
    step: Option<String>,
}

pub async fn allergy_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<StatusForm>,
) -> Result {
    let s = match f.status.as_str() {
        "none_known" => AllergyStatus::NoneKnown,
        "unknown" => AllergyStatus::Unknown,
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    let mut tx = state.db.begin().await?;
    if pt::by_id(&mut tx, id).await?.is_none() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    }
    let ok = allergies::record_status(&mut tx, &ctx.user, &ctx.client, id, s).await?;
    let code = if ok {
        "allergy_saved"
    } else {
        "allergy_active"
    };
    let to = allergy_back(&mut tx, id, f.visit, f.step.as_deref(), code).await?;
    tx.commit().await?;
    Ok(see_other(&headers, &to))
}

pub async fn archive(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ReasonForm>,
) -> Result {
    let back = |code: &str| Ok(see_other(&headers, &format!("/patients/{id}?msg={code}")));
    let Some(Some(reason)) = opt_text(&f.reason, 500) else {
        return back("reason");
    };
    let mut tx = state.db.begin().await?;
    match pt::archive(&mut tx, &ctx.user, &ctx.client, id, &reason).await? {
        ArchiveOutcome::Done => {
            tx.commit().await?;
            back("archived")
        }
        ArchiveOutcome::NotFound => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
        _ => back("unchanged"),
    }
}

pub async fn restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
) -> Result {
    let mut tx = state.db.begin().await?;
    match pt::restore(&mut tx, &ctx.user, &ctx.client, id).await? {
        ArchiveOutcome::Done => {
            tx.commit().await?;
            Ok(see_other(&headers, &format!("/patients/{id}?msg=restored")))
        }
        ArchiveOutcome::NotFound => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
        _ => Ok(see_other(
            &headers,
            &format!("/patients/{id}?msg=unchanged"),
        )),
    }
}

#[derive(Deserialize)]
pub struct MergeForm {
    #[serde(default)]
    keep_patient_no: String,
    #[serde(default)]
    reason: String,
}

pub async fn merge(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<MergeForm>,
) -> Result {
    let back = |code: &str| Ok(see_other(&headers, &format!("/patients/{id}?msg={code}")));
    let Some(Some(reason)) = opt_text(&f.reason, 500) else {
        return back("reason");
    };
    let plan = search::plan(&f.keep_patient_no);
    let Some(no) = plan.patient_no_exact else {
        return back("merge_target");
    };
    let mut tx = state.db.begin().await?;
    let Some(keep) = sqlx::query_scalar!("SELECT id FROM patient WHERE patient_no = $1", no)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return back("merge_target");
    };
    match pt::merge(&mut tx, &ctx.user, &ctx.client, id, keep, &reason).await? {
        ArchiveOutcome::Done => {
            tx.commit().await?;
            back("merged")
        }
        ArchiveOutcome::QueueConflict => back("merge_conflict"),
        ArchiveOutcome::BadTarget => back("merge_target"),
        ArchiveOutcome::NotFound => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
        ArchiveOutcome::NoChange => back("unchanged"),
    }
}

#[derive(Template)]
#[template(path = "privacy.html")]
struct PrivacyPage {
    l: Layout,
    privacy: PrivacyText,
}

pub async fn privacy(State(state): State<AppState>, ctx: Ctx) -> Result {
    let mut conn = state.db.acquire().await?;
    let privacy = privacy_text(&mut conn).await?;
    render(&PrivacyPage {
        l: Layout::for_ctx(&ctx),
        privacy,
    })
}
