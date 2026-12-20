//! Printing (M5; DOC-01–05, DOC-11, D-087). Admin only (D-030, SR-12).
//!
//! Print buttons post to a route that issues the document (or finds the stored one) and
//! redirects to its PDF, which the browser opens in a new tab for printing.

use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::visits::not_found;
use super::{AppState, Result, error_page_tr, local_time_text};
use crate::billing;
use crate::documents::{self, DocType, Document, Outcome, SickLeaveForm};
use crate::i18n::Tr;
use crate::patients::identity::today_wib;
use crate::visits;

/// One row of a documents table.
pub struct DocRow {
    pub id: i64,
    pub type_id: &'static str,
    pub number: String,
    pub issued: String,
    pub issued_by: String,
    pub visit_id: Option<i64>,
    pub visit_no: String,
    pub revision_no: String,
    pub status_id: &'static str,
    pub is_void: bool,
    pub void_reason: String,
    /// Admin can void it here (a nota is voided with its invoice).
    pub can_void: bool,
}

pub fn rows(tr: &Tr, docs: &[Document]) -> Vec<DocRow> {
    docs.iter()
        .map(|d| DocRow {
            id: d.id,
            type_id: d.doc_type.message_id(),
            number: d.number.clone().unwrap_or_else(|| "–".to_owned()),
            issued: local_time_text(d.issued_at),
            issued_by: d.issued_by.clone(),
            visit_id: d.visit_id,
            visit_no: d.visit_no.map(|n| n.to_string()).unwrap_or_default(),
            revision_no: d.revision_no.map(|n| n.to_string()).unwrap_or_default(),
            status_id: if d.is_void() {
                "doc-status-void"
            } else if d.replaced_at.is_some() {
                "doc-status-replaced"
            } else {
                "doc-status-issued"
            },
            is_void: d.is_void(),
            void_reason: if d.void_auto {
                tr.t("doc-void-auto")
            } else {
                d.void_reason.clone().unwrap_or_default()
            },
            can_void: d.is_current() && d.doc_type != DocType::Nota,
        })
        .collect()
}

/// A visit's documents, for the visit pages.
pub async fn for_visit(
    conn: &mut sqlx::PgConnection,
    tr: &Tr,
    visit_id: i64,
) -> anyhow::Result<Vec<DocRow>> {
    let docs = documents::list(
        conn,
        &documents::Filter {
            visit_id: Some(visit_id),
            ..Default::default()
        },
    )
    .await?;
    Ok(rows(tr, &docs))
}

/// A patient's documents, for the patient page.
pub async fn for_patient(
    conn: &mut sqlx::PgConnection,
    tr: &Tr,
    patient_id: i64,
) -> anyhow::Result<Vec<DocRow>> {
    let docs = documents::list(
        conn,
        &documents::Filter {
            patient_id: Some(patient_id),
            ..Default::default()
        },
    )
    .await?;
    Ok(rows(tr, &docs))
}

fn pdf_url(id: i64) -> String {
    format!("/documents/{id}/pdf")
}

#[derive(Deserialize, Default)]
pub struct PrintForm {
    #[serde(default)]
    revision_id: String,
}

/// `POST /visits/{id}/print/{kind}`: `resep`, `consent` or `summary`.
pub async fn print_visit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, kind)): Path<(i64, String)>,
    Form(f): Form<PrintForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let (u, c, files, today) = (&ctx.user, &ctx.client, &state.files, today_wib());
    let (out, step) = match kind.as_str() {
        "resep" => (
            documents::print_resep(&mut tx, files, u, c, &head, today).await?,
            "prescription",
        ),
        "consent" => (
            documents::print_consent(&mut tx, files, u, c, &head, today).await?,
            "consent",
        ),
        "summary" => {
            let rev = f.revision_id.trim().parse().unwrap_or(head.revision_id);
            (
                documents::print_summary(&mut tx, files, u, c, head.id, rev, today).await?,
                "finish",
            )
        }
        _ => return Ok(not_found(&ctx)),
    };
    match out {
        Outcome::Done(doc) => {
            tx.commit().await?;
            Ok(see_other(&headers, &pdf_url(doc)))
        }
        Outcome::Invalid(e) => Ok(see_other(&headers, &format!("/visits/{id}/{step}?err={e}"))),
        Outcome::NotFound => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize, Default)]
pub struct SickForm {
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    start_date: String,
    #[serde(default)]
    days: String,
}

/// `POST /visits/{id}/sick-leave`: issues a *surat sakit* and opens it.
pub async fn sick_leave(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<SickForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let form = SickLeaveForm {
        purpose: f.purpose,
        start_date: f.start_date,
        days: f.days,
    };
    match documents::issue_sick_leave(
        &mut tx,
        &state.files,
        &ctx.user,
        &ctx.client,
        &head,
        &form,
        today_wib(),
    )
    .await?
    {
        Outcome::Done(doc) => {
            tx.commit().await?;
            Ok(see_other(&headers, &pdf_url(doc)))
        }
        Outcome::Invalid(e) => Ok(see_other(&headers, &format!("/visits/{id}/finish?err={e}"))),
        Outcome::NotFound => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize, Default)]
pub struct NotaForm {
    #[serde(default)]
    update: String,
}

/// `POST /invoices/{id}/nota`: prints the stored nota, or with `update=1` an updated one.
pub async fn nota(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<NotaForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(inv) = billing::invoice(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = documents::print_nota(
        &mut tx,
        &state.files,
        &ctx.user,
        &ctx.client,
        id,
        !f.update.is_empty(),
        today_wib(),
    )
    .await?;
    match out {
        Outcome::Done(doc) => {
            tx.commit().await?;
            Ok(see_other(&headers, &pdf_url(doc)))
        }
        Outcome::Invalid(e) => {
            let back = match inv.visit_id {
                Some(v) => format!("/visits/{v}/fee?err={e}"),
                None => format!("/patients/{}/billing?err={e}", inv.patient_id),
            };
            Ok(see_other(&headers, &back))
        }
        Outcome::NotFound => Ok(not_found(&ctx)),
    }
}

async fn send_pdf(state: &AppState, ctx: &Ctx, id: i64, void_copy: bool) -> Result {
    let mut tx = state.db.begin().await?;
    let Some((bytes, name)) =
        documents::pdf(&mut tx, &state.files, &ctx.user, &ctx.client, id, void_copy).await?
    else {
        return Ok(not_found(ctx));
    };
    tx.commit().await?;
    let mut r = bytes.into_response();
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/pdf"),
    );
    // The name has no patient data (`RX-2026-00001.pdf`).
    if let Ok(v) = HeaderValue::from_str(&format!("inline; filename=\"{name}\"")) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(r)
}

/// `GET /documents/{id}/pdf`: the stored PDF (reprints are identical, SR-13).
pub async fn pdf(State(state): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Result {
    send_pdf(&state, &ctx, id, false).await
}

/// `GET /documents/{id}/void.pdf`: the copy marked "BATAL".
pub async fn void_pdf(State(state): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Result {
    send_pdf(&state, &ctx, id, true).await
}

#[derive(Deserialize, Default)]
pub struct VoidForm {
    #[serde(default)]
    reason: String,
    /// `patient`, or the visit page to return to: a step or `revisions`.
    #[serde(default)]
    back: String,
}

/// `POST /documents/{id}/void`.
pub async fn void(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<VoidForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(d) = documents::get(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = documents::void(&mut tx, &ctx.user, &ctx.client, id, &f.reason).await?;
    let (key, val) = match out {
        Outcome::Done(_) => {
            tx.commit().await?;
            ("msg", "doc_void")
        }
        Outcome::Invalid(e) => ("err", e),
        Outcome::NotFound => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    };
    let visit_page =
        |b: &str| b == "revisions" || super::visits::STEPS.iter().any(|(step, _)| *step == b);
    let to = match (f.back.as_str(), d.visit_id) {
        (b, Some(v)) if visit_page(b) => format!("/visits/{v}/{b}?{key}={val}#documents"),
        _ => format!("/patients/{}?{key}={val}#documents", d.patient_id),
    };
    Ok(see_other(&headers, &to))
}

/// For the fee step: the invoice's current nota number and whether it is out of date.
pub async fn nota_state(
    conn: &mut sqlx::PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Option<(String, bool)>> {
    let Some(cur) = documents::current_nota(conn, invoice_id).await? else {
        return Ok(None);
    };
    let stale = documents::nota_is_stale(conn, invoice_id).await?;
    Ok(Some((cur.number.unwrap_or_default(), stale)))
}
