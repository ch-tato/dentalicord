//! Practice settings page (SET-01), Admin only; also shows the loaded reference data.

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::patients::Errors;
use super::{AppState, Layout, Result, render};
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
