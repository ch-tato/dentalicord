//! Settings screens for the procedure catalogue, drug list and templates (SET-02, BIL-01;
//! D-022, D-025, D-062). Admin only. Each page lists the entries and has one form: a new
//! entry, or the one being edited.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::patients::date_text;
use super::visits::not_found;
use super::{AppState, Layout, Result, render};
use crate::catalogue::{
    self, DrugForm, Errors, PriceItemForm, TemplateForm, TemplateKind, TemplateTopic,
};
use crate::i18n::Locale;
use crate::money;
use crate::patients::identity::today_wib;
use crate::visits::prescription::DosageForm;

#[derive(Deserialize)]
pub struct SavedQuery {
    saved: Option<String>,
}

fn field_error(errors: &Errors, field: &str) -> Option<&'static str> {
    errors.iter().find(|(f, _)| *f == field).map(|(_, m)| *m)
}

// --- Procedure catalogue ---------------------------------------------------------------------

pub struct ItemRow {
    pub id: i64,
    pub name: String,
    pub category: String,
    pub code: String,
    pub price: String,
    pub requires_consent: bool,
    pub bpjs_covered: bool,
    pub is_active: bool,
}

#[derive(Template)]
#[template(path = "settings_catalogue.html")]
struct CataloguePage {
    l: Layout,
    rows: Vec<ItemRow>,
    edit_id: Option<i64>,
    f: PriceItemForm,
    history: Vec<(String, String)>,
    errors: Errors,
    saved: bool,
}

impl CataloguePage {
    fn e(&self, field: &str) -> Option<&'static str> {
        field_error(&self.errors, field)
    }
}

fn price_text(p: Option<i64>, locale: Locale) -> String {
    p.map(|v| money::format(v, locale)).unwrap_or_default()
}

async fn catalogue_render(
    state: &AppState,
    ctx: &Ctx,
    edit_id: Option<i64>,
    typed: Option<PriceItemForm>,
    errors: Errors,
    saved: bool,
) -> Result<Option<CataloguePage>> {
    let locale = ctx.user.locale;
    let today = today_wib();
    let mut conn = state.db.acquire().await?;
    let items = catalogue::price_items(&mut conn, false, today).await?;
    let (f, history) = match edit_id {
        Some(id) => {
            let Some(i) = items.iter().find(|i| i.id == id) else {
                return Ok(None);
            };
            let history = catalogue::price_history(&mut conn, id)
                .await?
                .into_iter()
                .map(|h| (date_text(h.valid_from), price_text(h.price, locale)))
                .collect();
            let f = typed.unwrap_or_else(|| PriceItemForm {
                name: i.name.clone(),
                category: i.category.clone().unwrap_or_default(),
                default_code: i.default_code.clone().unwrap_or_default(),
                requires_consent: i.requires_consent,
                bpjs_covered: i.bpjs_covered,
                is_active: i.is_active,
                suggested_price: i
                    .suggested_price
                    .map(|p| crate::money::group(p, locale))
                    .unwrap_or_default(),
            });
            (f, history)
        }
        None => (
            typed.unwrap_or(PriceItemForm {
                is_active: true,
                ..PriceItemForm::default()
            }),
            vec![],
        ),
    };
    Ok(Some(CataloguePage {
        l: Layout::for_ctx(ctx),
        rows: items
            .into_iter()
            .map(|i| ItemRow {
                id: i.id,
                name: i.name,
                category: i.category.unwrap_or_default(),
                code: i.default_code.unwrap_or_default(),
                price: price_text(i.suggested_price, locale),
                requires_consent: i.requires_consent,
                bpjs_covered: i.bpjs_covered,
                is_active: i.is_active,
            })
            .collect(),
        edit_id,
        f,
        history,
        errors,
        saved,
    }))
}

pub async fn catalogue_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<SavedQuery>,
) -> Result {
    match catalogue_render(&state, &ctx, None, None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

pub async fn catalogue_item_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<SavedQuery>,
) -> Result {
    match catalogue_render(&state, &ctx, Some(id), None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct ItemFormIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    default_code: String,
    #[serde(default)]
    requires_consent: Option<String>,
    #[serde(default)]
    bpjs_covered: Option<String>,
    #[serde(default)]
    is_active: Option<String>,
    #[serde(default)]
    suggested_price: String,
}

async fn catalogue_save(
    state: &AppState,
    headers: &HeaderMap,
    ctx: &Ctx,
    id: Option<i64>,
    f: ItemFormIn,
) -> Result {
    let form = PriceItemForm {
        name: f.name,
        category: f.category,
        default_code: f.default_code,
        requires_consent: f.requires_consent.is_some(),
        bpjs_covered: f.bpjs_covered.is_some(),
        is_active: f.is_active.is_some(),
        suggested_price: f.suggested_price,
    };
    let mut tx = state.db.begin().await?;
    match catalogue::save_price_item(&mut tx, &ctx.user, &ctx.client, id, &form, today_wib())
        .await?
    {
        Ok(saved) => {
            tx.commit().await?;
            Ok(see_other(
                headers,
                &format!("/settings/catalogue/{saved}?saved=1"),
            ))
        }
        Err(errors) => {
            tx.rollback().await?;
            match catalogue_render(state, ctx, id, Some(form), errors, false).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(ctx)),
            }
        }
    }
}

pub async fn catalogue_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<ItemFormIn>,
) -> Result {
    catalogue_save(&state, &headers, &ctx, None, f).await
}

pub async fn catalogue_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ItemFormIn>,
) -> Result {
    catalogue_save(&state, &headers, &ctx, Some(id), f).await
}

// --- Drug list ---------------------------------------------------------------------------------

pub struct DrugRow {
    pub id: i64,
    pub name: String,
    pub strength: String,
    pub form_id: &'static str,
    pub signa: String,
    pub quantity: String,
    pub is_active: bool,
}

#[derive(Template)]
#[template(path = "settings_drugs.html")]
struct DrugsPage {
    l: Layout,
    rows: Vec<DrugRow>,
    edit_id: Option<i64>,
    f: DrugForm,
    forms: Vec<(&'static str, &'static str)>,
    errors: Errors,
    saved: bool,
}

impl DrugsPage {
    fn e(&self, field: &str) -> Option<&'static str> {
        field_error(&self.errors, field)
    }
}

async fn drugs_render(
    state: &AppState,
    ctx: &Ctx,
    edit_id: Option<i64>,
    typed: Option<DrugForm>,
    errors: Errors,
    saved: bool,
) -> Result<Option<DrugsPage>> {
    let mut conn = state.db.acquire().await?;
    let list = catalogue::drugs(&mut conn, false).await?;
    let f = match edit_id {
        Some(id) => {
            let Some(d) = list.iter().find(|d| d.id == id) else {
                return Ok(None);
            };
            typed.unwrap_or_else(|| DrugForm {
                name: d.name.clone(),
                strength: d.strength.clone(),
                dosage_form: d.dosage_form.code().to_owned(),
                default_signa: d.default_signa.clone().unwrap_or_default(),
                default_quantity: d
                    .default_quantity
                    .map(|q| q.to_string())
                    .unwrap_or_default(),
                kfa_code: d.kfa_code.clone().unwrap_or_default(),
                is_active: d.is_active,
            })
        }
        None => typed.unwrap_or(DrugForm {
            is_active: true,
            ..DrugForm::default()
        }),
    };
    Ok(Some(DrugsPage {
        l: Layout::for_ctx(ctx),
        rows: list
            .into_iter()
            .map(|d| DrugRow {
                id: d.id,
                name: d.name,
                strength: d.strength,
                form_id: d.dosage_form.message_id(),
                signa: d.default_signa.unwrap_or_default(),
                quantity: d
                    .default_quantity
                    .map(|q| q.to_string())
                    .unwrap_or_default(),
                is_active: d.is_active,
            })
            .collect(),
        edit_id,
        f,
        forms: DosageForm::ALL
            .iter()
            .map(|f| (f.code(), f.message_id()))
            .collect(),
        errors,
        saved,
    }))
}

pub async fn drugs_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<SavedQuery>,
) -> Result {
    match drugs_render(&state, &ctx, None, None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

pub async fn drug_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<SavedQuery>,
) -> Result {
    match drugs_render(&state, &ctx, Some(id), None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct DrugFormIn {
    #[serde(default)]
    name: String,
    #[serde(default)]
    strength: String,
    #[serde(default)]
    dosage_form: String,
    #[serde(default)]
    default_signa: String,
    #[serde(default)]
    default_quantity: String,
    #[serde(default)]
    kfa_code: String,
    #[serde(default)]
    is_active: Option<String>,
}

async fn drug_save(
    state: &AppState,
    headers: &HeaderMap,
    ctx: &Ctx,
    id: Option<i64>,
    f: DrugFormIn,
) -> Result {
    let form = DrugForm {
        name: f.name,
        strength: f.strength,
        dosage_form: f.dosage_form,
        default_signa: f.default_signa,
        default_quantity: f.default_quantity,
        kfa_code: f.kfa_code,
        is_active: f.is_active.is_some(),
    };
    let mut tx = state.db.begin().await?;
    match catalogue::save_drug(&mut tx, &ctx.user, &ctx.client, id, &form).await? {
        Ok(saved) => {
            tx.commit().await?;
            Ok(see_other(
                headers,
                &format!("/settings/drugs/{saved}?saved=1"),
            ))
        }
        Err(errors) => {
            tx.rollback().await?;
            match drugs_render(state, ctx, id, Some(form), errors, false).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(ctx)),
            }
        }
    }
}

pub async fn drug_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<DrugFormIn>,
) -> Result {
    drug_save(&state, &headers, &ctx, None, f).await
}

pub async fn drug_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<DrugFormIn>,
) -> Result {
    drug_save(&state, &headers, &ctx, Some(id), f).await
}

// --- Templates ---------------------------------------------------------------------------------

pub struct TemplateRow {
    pub id: i64,
    pub kind_id: &'static str,
    pub topic_id: &'static str,
    pub title: String,
    pub is_active: bool,
}

#[derive(Template)]
#[template(path = "settings_templates.html")]
struct TemplatesPage {
    l: Layout,
    rows: Vec<TemplateRow>,
    edit_id: Option<i64>,
    f: TemplateForm,
    kinds: Vec<(&'static str, &'static str)>,
    topics: Vec<(&'static str, &'static str)>,
    errors: Errors,
    saved: bool,
}

impl TemplatesPage {
    fn e(&self, field: &str) -> Option<&'static str> {
        field_error(&self.errors, field)
    }
}

async fn templates_render(
    state: &AppState,
    ctx: &Ctx,
    edit_id: Option<i64>,
    typed: Option<TemplateForm>,
    errors: Errors,
    saved: bool,
) -> Result<Option<TemplatesPage>> {
    let mut conn = state.db.acquire().await?;
    let list: Vec<_> = catalogue::templates(&mut conn, None, false)
        .await?
        .into_iter()
        .filter(|t| t.kind != TemplateKind::ConsentInfo)
        .collect();
    let f = match edit_id {
        Some(id) => {
            let Some(t) = list.iter().find(|t| t.id == id) else {
                return Ok(None);
            };
            typed.unwrap_or_else(|| TemplateForm {
                kind: t.kind.code().to_owned(),
                topic: t.topic.code().to_owned(),
                title: t.title.clone(),
                body_id: t.body_id.clone(),
                body_en: t.body_en.clone().unwrap_or_default(),
                is_active: t.is_active,
            })
        }
        None => typed.unwrap_or(TemplateForm {
            kind: "aftercare".to_owned(),
            topic: "other".to_owned(),
            is_active: true,
            ..TemplateForm::default()
        }),
    };
    Ok(Some(TemplatesPage {
        l: Layout::for_ctx(ctx),
        rows: list
            .into_iter()
            .map(|t| TemplateRow {
                id: t.id,
                kind_id: t.kind.message_id(),
                topic_id: t.topic.message_id(),
                title: t.title,
                is_active: t.is_active,
            })
            .collect(),
        edit_id,
        f,
        kinds: [TemplateKind::Aftercare, TemplateKind::Tips]
            .iter()
            .map(|k| (k.code(), k.message_id()))
            .collect(),
        topics: TemplateTopic::ALL
            .iter()
            .map(|t| (t.code(), t.message_id()))
            .collect(),
        errors,
        saved,
    }))
}

pub async fn templates_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Query(q): Query<SavedQuery>,
) -> Result {
    match templates_render(&state, &ctx, None, None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

pub async fn template_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<SavedQuery>,
) -> Result {
    match templates_render(&state, &ctx, Some(id), None, vec![], q.saved.is_some()).await? {
        Some(p) => render(&p),
        None => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct TemplateFormIn {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    topic: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body_id: String,
    #[serde(default)]
    body_en: String,
    #[serde(default)]
    is_active: Option<String>,
}

async fn template_save(
    state: &AppState,
    headers: &HeaderMap,
    ctx: &Ctx,
    id: Option<i64>,
    f: TemplateFormIn,
) -> Result {
    let form = TemplateForm {
        kind: f.kind,
        topic: f.topic,
        title: f.title,
        body_id: f.body_id,
        body_en: f.body_en,
        is_active: f.is_active.is_some(),
    };
    let mut tx = state.db.begin().await?;
    match catalogue::save_template(&mut tx, &ctx.user, &ctx.client, id, &form).await? {
        Ok(saved) => {
            tx.commit().await?;
            Ok(see_other(
                headers,
                &format!("/settings/templates/{saved}?saved=1"),
            ))
        }
        Err(errors) => {
            tx.rollback().await?;
            match templates_render(state, ctx, id, Some(form), errors, false).await? {
                Some(p) => Ok((StatusCode::UNPROCESSABLE_ENTITY, render(&p)?).into_response()),
                None => Ok(not_found(ctx)),
            }
        }
    }
}

pub async fn template_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<TemplateFormIn>,
) -> Result {
    template_save(&state, &headers, &ctx, None, f).await
}

pub async fn template_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<TemplateFormIn>,
) -> Result {
    template_save(&state, &headers, &ctx, Some(id), f).await
}
