//! Practice settings page (SET-01), Admin only; also shows the loaded reference data.

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;

use axum::extract::Path;
use axum::http::StatusCode;

use super::guard::{Ctx, see_other};
use super::patients::Errors;
use super::{AppState, Layout, Result, render};
use crate::icd::{self, UpdateOutcome};
use crate::refdata::CodeSet;
use crate::settings::{self, SaveOutcome, SettingsForm};

pub struct Dataset {
    pub kind_id: &'static str,
    pub version: String,
    pub rows: i32,
    pub loaded: String,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    l: Layout,
    f: SettingsForm,
    errors: Errors,
    highest: i32,
    datasets: Vec<Dataset>,
    missing: Vec<&'static str>,
    privacy_version: String,
    msg: String,
    logo: String,
}

impl SettingsPage {
    fn e(&self, field: &str) -> String {
        self.errors.get(field)
    }
}

fn kind_id(kind: &str) -> &'static str {
    match kind {
        "icd10" => "ref-icd10",
        "icd9cm" => "ref-icd9cm",
        "regions" => "ref-regions",
        "odontogram" => "ref-odontogram",
        "icd-labels" => "ref-icd-labels",
        _ => "ref-unknown",
    }
}

async fn page_with(
    state: &AppState,
    ctx: &Ctx,
    form: Option<SettingsForm>,
    errors: Vec<(&'static str, &'static str)>,
    msg: Option<&str>,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let s = settings::get(&mut conn).await?;
    let loaded = crate::refdata::datasets(&state.db).await?;
    let logo = super::attachments::LogoBlock::load(&mut conn, ctx, None)
        .await?
        .render()?;
    let missing = ["icd10", "icd9cm", "regions", "odontogram"]
        .into_iter()
        .filter(|k| !loaded.iter().any(|d| d.0 == *k))
        .map(kind_id)
        .collect();
    render(&SettingsPage {
        l: Layout::for_ctx(ctx),
        f: form.unwrap_or(s.form),
        errors: Errors::new(ctx.tr(), errors),
        highest: s.highest_patient_no,
        datasets: loaded
            .into_iter()
            .map(|(kind, version, rows, at)| Dataset {
                kind_id: kind_id(&kind),
                version,
                rows,
                loaded: super::local_time_text(at),
            })
            .collect(),
        missing,
        privacy_version: s.privacy_notice_version,
        msg: msg.map(|m| ctx.tr().t(m)).unwrap_or_default(),
        logo,
    })
}

#[derive(Deserialize)]
pub struct MsgQuery {
    msg: Option<String>,
}

pub async fn page(State(state): State<AppState>, ctx: Ctx, Query(q): Query<MsgQuery>) -> Result {
    let msg = match q.msg.as_deref() {
        Some("saved") => Some("settings-saved"),
        Some("unchanged") => Some("settings-unchanged"),
        _ => None,
    };
    page_with(&state, &ctx, None, vec![], msg).await
}

pub async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<SettingsForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    match settings::save(&mut tx, &ctx.user, &ctx.client, &f).await? {
        SaveOutcome::Saved => {
            tx.commit().await?;
            Ok(see_other(&headers, "/settings?msg=saved"))
        }
        SaveOutcome::Unchanged => Ok(see_other(&headers, "/settings?msg=unchanged")),
        SaveOutcome::Invalid(errors) => {
            tx.rollback().await?;
            page_with(&state, &ctx, Some(f), errors, None).await
        }
    }
}

// --- ICD labels and shortlists (D-076) ---------------------------------------------------

pub struct CodeLine {
    pub code: String,
    pub title_en: String,
    pub label_id: String,
    pub shortlist: bool,
    pub selectable: bool,
}

#[derive(Template)]
#[template(path = "settings_codes.html")]
struct CodesPage {
    l: Layout,
    set: &'static str,
    q: String,
    rows: Vec<CodeLine>,
    msg: String,
    msg_ok: bool,
}

#[derive(Deserialize)]
pub struct CodesQuery {
    #[serde(default)]
    set: String,
    #[serde(default)]
    q: String,
    msg: Option<String>,
}

/// `GET /settings/codes?set=icd10|icd9cm&q=`: search, then edit a code's label and
/// shortlist flag. An empty query lists the shortlist.
pub async fn codes(State(state): State<AppState>, ctx: Ctx, Query(q): Query<CodesQuery>) -> Result {
    let set = CodeSet::parse(&q.set).unwrap_or(CodeSet::Icd10);
    let text: String = q.q.chars().take(100).collect();
    let mut conn = state.db.acquire().await?;
    let rows = icd::search(&mut conn, set, &text, false)
        .await?
        .into_iter()
        .map(|c| CodeLine {
            code: c.code,
            title_en: c.title_en,
            label_id: c.label_id.unwrap_or_default(),
            shortlist: c.is_dental_shortlist,
            selectable: c.is_billable,
        })
        .collect();
    let tr = ctx.tr();
    let (msg, msg_ok) = match q.msg.as_deref() {
        Some("saved") => (tr.t("codes-msg-saved"), true),
        Some("unchanged") => (tr.t("settings-unchanged"), true),
        Some("too_long") => (tr.t("codes-msg-too-long"), false),
        _ => (String::new(), true),
    };
    render(&CodesPage {
        l: Layout::for_ctx(&ctx),
        set: set.name(),
        q: text,
        rows,
        msg,
        msg_ok,
    })
}

#[derive(Deserialize)]
pub struct CodeForm {
    #[serde(default)]
    label_id: String,
    #[serde(default)]
    shortlist: Option<String>,
    #[serde(default)]
    q: String,
}

pub async fn code_save(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((set, code)): Path<(String, String)>,
    Form(f): Form<CodeForm>,
) -> Result {
    let Some(set) = CodeSet::parse(&set) else {
        return Ok(super::error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let mut tx = state.db.begin().await?;
    let out = icd::update(
        &mut tx,
        &ctx.user,
        &ctx.client,
        set,
        &code,
        &f.label_id,
        f.shortlist.is_some(),
    )
    .await?;
    let msg = match out {
        UpdateOutcome::Saved => {
            tx.commit().await?;
            "saved"
        }
        UpdateOutcome::Unchanged => "unchanged",
        UpdateOutcome::TooLong => "too_long",
        UpdateOutcome::NotFound => {
            return Ok(super::error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
        }
    };
    let q: String = form_urlencoded::Serializer::new(String::new())
        .append_pair("set", set.name())
        .append_pair("q", &f.q)
        .append_pair("msg", msg)
        .finish();
    Ok(see_other(&headers, &format!("/settings/codes?{q}")))
}
