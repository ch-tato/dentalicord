//! Attachments (MR-08, ATT-01–03; D-078): upload, list, viewer, files, archive. Admin only.
//!
//! Uploads come through htmx with the CSRF header (the guard refuses a multipart body
//! without it). File names from the browser are never stored or logged.

use askama::Template;
use axum::Form;
use axum::body::Bytes;
use axum::extract::multipart::{Multipart, MultipartError};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use sqlx::PgConnection;

use super::guard::{Ctx, see_other};
use super::patients::date_text;
use super::visits::{err_url, step_url};
use super::{AppState, Layout, Result, error_page_tr, local_date, render};
use crate::attachments::{self as att, Attachment, Kind, Mime, NewAttachment, Refused};
use crate::files::Variant;
use crate::patients::identity::{parse_iso_date, today_wib};
use crate::visits::diagnoses::Outcome;
use crate::visits::{self, VisitHead, consent};

/// The whole request may be a little larger than the file it carries.
pub const UPLOAD_BODY_LIMIT: usize = att::MAX_BYTES + 512 * 1024;
const MAX_CAPTION: usize = 500;

pub struct Item {
    pub id: i64,
    pub kind_id: &'static str,
    pub caption: String,
    pub taken: String,
    pub visit_no: Option<i64>,
    pub is_image: bool,
    pub archived: bool,
}

#[derive(Template)]
#[template(path = "attachment_list.html")]
pub struct AttachmentList {
    l: Layout,
    items: Vec<Item>,
    upload_url: String,
    kinds: Vec<(&'static str, &'static str)>,
    editable: bool,
    error: Option<&'static str>,
    ok: bool,
    today: String,
    /// The upload form waits behind a button (patient page); open on the visit step.
    folded: bool,
}

impl AttachmentList {
    /// The list for a visit step (`visit` given) or the patient page.
    pub async fn load(
        conn: &mut PgConnection,
        ctx: &Ctx,
        patient_id: i64,
        visit: Option<&VisitHead>,
        error: Option<&'static str>,
    ) -> anyhow::Result<Self> {
        let list = att::list(conn, patient_id, visit.map(|v| v.id), visit.is_none()).await?;
        let archived_patient = sqlx::query_scalar!(
            r#"SELECT archived_at IS NOT NULL AS "a!" FROM patient WHERE id = $1"#,
            patient_id
        )
        .fetch_one(&mut *conn)
        .await?;
        Ok(Self {
            l: Layout::for_ctx(ctx),
            items: list.iter().map(item).collect(),
            upload_url: match visit {
                Some(v) => format!("/visits/{}/attachments", v.id),
                None => format!("/patients/{patient_id}/attachments"),
            },
            kinds: Kind::ALL
                .iter()
                .map(|k| (k.code(), k.message_id()))
                .collect(),
            // D-083: files can be added to a finalized visit too (they hang on the visit,
            // not a revision, and never change).
            editable: !archived_patient,
            error,
            ok: false,
            today: iso(today_wib()),
            folded: visit.is_none() && error.is_none(),
        })
    }
}

fn iso(d: time::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

fn item(a: &Attachment) -> Item {
    Item {
        id: a.id,
        kind_id: a.kind.message_id(),
        caption: a.caption.clone().unwrap_or_default(),
        taken: a
            .taken_at
            .map_or_else(|| date_text(local_date(a.created_at)), date_text),
        visit_no: a.visit_no,
        is_image: a.is_image(),
        archived: a.archived_at.is_some(),
    }
}

pub fn render_list(list: &AttachmentList) -> anyhow::Result<String> {
    Ok(list.render()?)
}

/// The upload form's fields. The file is read last, whatever its order in the body.
#[derive(Default)]
struct Upload {
    kind: Option<Kind>,
    taken_at: String,
    caption: String,
    file: Option<Bytes>,
}

enum UploadError {
    Refused(Refused),
    Invalid(&'static str),
}

async fn read_upload(mut mp: Multipart) -> std::result::Result<Upload, UploadError> {
    let too_large = |e: MultipartError| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            UploadError::Refused(Refused::TooLarge)
        } else {
            UploadError::Invalid("att-error-form")
        }
    };
    let mut u = Upload::default();
    while let Some(field) = mp.next_field().await.map_err(too_large)? {
        match field.name() {
            Some("file") => u.file = Some(field.bytes().await.map_err(too_large)?),
            Some("kind") => u.kind = Kind::parse(&field.text().await.map_err(too_large)?),
            Some("taken_at") => u.taken_at = field.text().await.map_err(too_large)?,
            Some("caption") => u.caption = field.text().await.map_err(too_large)?,
            _ => {}
        }
    }
    Ok(u)
}

/// Validates and stores the upload; returns the message id of a refusal.
async fn accept(
    state: &AppState,
    ctx: &Ctx,
    patient_id: i64,
    visit_id: Option<i64>,
    mp: Multipart,
    kind: Option<Kind>,
) -> anyhow::Result<std::result::Result<i64, &'static str>> {
    let u = match read_upload(mp).await {
        Ok(u) => u,
        Err(UploadError::Refused(r)) => return Ok(Err(r.message_id())),
        Err(UploadError::Invalid(m)) => return Ok(Err(m)),
    };
    let Some(kind) = kind.or(u.kind) else {
        return Ok(Err("att-error-kind"));
    };
    let taken_at = match u.taken_at.trim() {
        "" => None,
        d => match parse_iso_date(d) {
            Some(d) if d <= today_wib() => Some(d),
            _ => return Ok(Err("att-error-date")),
        },
    };
    let caption = Some(u.caption.trim()).filter(|c| !c.is_empty());
    if caption.is_some_and(|c| c.chars().count() > MAX_CAPTION) {
        return Ok(Err("att-error-caption"));
    }
    let Some(bytes) = u.file.filter(|b| !b.is_empty()) else {
        return Ok(Err(Refused::Empty.message_id()));
    };
    // Decoding is CPU work: keep it off the async workers.
    let probe = bytes.clone();
    let processed = match tokio::task::spawn_blocking(move || att::process(&probe)).await? {
        Ok(p) => p,
        Err(r) => return Ok(Err(r.message_id())),
    };
    let size = i64::try_from(bytes.len())?;
    let key = att::store(&state.files, bytes, &processed).await?;
    let mut tx = state.db.begin().await?;
    let id = att::create(
        &mut tx,
        &ctx.user,
        &ctx.client,
        &NewAttachment {
            patient_id,
            visit_id,
            kind,
            taken_at,
            caption,
            storage_key: &key,
            mime: processed.mime,
            size_bytes: size,
            width: processed.width,
            height: processed.height,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(id))
}

async fn list_reply(
    state: &AppState,
    ctx: &Ctx,
    patient_id: i64,
    visit_id: Option<i64>,
    outcome: std::result::Result<i64, &'static str>,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let head = match visit_id {
        Some(v) => visits::head(&mut conn, v).await?,
        None => None,
    };
    let mut list =
        AttachmentList::load(&mut conn, ctx, patient_id, head.as_ref(), outcome.err()).await?;
    list.ok = outcome.is_ok();
    let status = if outcome.is_ok() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    Ok((status, Html(list.render()?)).into_response())
}

/// `POST /visits/{id}/attachments` (multipart, htmx): returns the updated list.
pub async fn upload_to_visit(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    mp: Multipart,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let Some(head) = visits::head(&mut conn, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    drop(conn);
    // D-083: a late file on a finalized visit is accepted (and audited like any upload).
    let outcome = accept(&state, &ctx, head.patient_id, Some(head.id), mp, None).await?;
    list_reply(&state, &ctx, head.patient_id, Some(head.id), outcome).await
}

/// `POST /visits/{id}/consent/scan` (multipart): the scan of the signed consent form,
/// stored as a "signed document" attachment of the visit and linked to the consent.
pub async fn consent_scan(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    mp: Multipart,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let Some(head) = visits::head(&mut conn, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    if !head.is_draft() {
        return Ok(see_other(&headers, &step_url(id, "consent", "finalized")));
    }
    if consent::load(&mut conn, head.revision_id).await?.is_none() {
        return Ok(see_other(
            &headers,
            &err_url(id, "consent", "consent-error-none"),
        ));
    }
    drop(conn);
    let outcome = accept(
        &state,
        &ctx,
        head.patient_id,
        Some(head.id),
        mp,
        Some(Kind::SignedDocumentScan),
    )
    .await?;
    let att_id = match outcome {
        Ok(a) => a,
        Err(m) => return Ok(see_other(&headers, &err_url(id, "consent", m))),
    };
    let mut tx = state.db.begin().await?;
    let out = consent::set_scan(&mut tx, &ctx.user, &ctx.client, &head, att_id).await?;
    tx.commit().await?;
    let to = match out {
        Outcome::Done => step_url(id, "consent", "scan_saved"),
        Outcome::Invalid(m) => err_url(id, "consent", m),
        _ => step_url(id, "consent", "finalized"),
    };
    Ok(see_other(&headers, &to))
}

/// `POST /patients/{id}/attachments` (multipart, htmx): a file not tied to a visit.
pub async fn upload_to_patient(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(patient_id): Path<i64>,
    mp: Multipart,
) -> Result {
    let mut conn = state.db.acquire().await?;
    let archived = sqlx::query_scalar!(
        r#"SELECT archived_at IS NOT NULL AS "a!" FROM patient WHERE id = $1"#,
        patient_id
    )
    .fetch_optional(&mut *conn)
    .await?;
    drop(conn);
    let outcome = match archived {
        None => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
        Some(true) => Err("att-error-archived-patient"),
        Some(false) => accept(&state, &ctx, patient_id, None, mp, None).await?,
    };
    list_reply(&state, &ctx, patient_id, None, outcome).await
}

// --- Viewer and files -----------------------------------------------------------------------

#[derive(Template)]
#[template(path = "attachment.html")]
struct ViewerPage {
    l: Layout,
    a: Item,
    patient_id: i64,
    patient_no: String,
    name: String,
    visit_id: Option<i64>,
    mime: String,
    size_kb: i64,
    dimensions: String,
    archive_reason: String,
    msg: String,
}

#[derive(Deserialize)]
pub struct MsgQuery {
    msg: Option<String>,
}

/// `GET /attachments/{id}`: preview, details, archive/restore. The view is audited.
pub async fn viewer(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    axum::extract::Query(q): axum::extract::Query<MsgQuery>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(a) = att::get(&mut tx, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let (patient_no, name) = super::visits::patient_name(&mut tx, a.patient_id).await?;
    att::record_view(&mut tx, &ctx.user, &ctx.client, &a).await?;
    tx.commit().await?;
    let tr = ctx.tr();
    let msg = match q.msg.as_deref() {
        Some("archived") => tr.t("att-msg-archived"),
        Some("restored") => tr.t("att-msg-restored"),
        Some("reason") => tr.t("att-msg-reason"),
        _ => String::new(),
    };
    render(&ViewerPage {
        l: Layout::for_ctx(&ctx),
        a: item(&a),
        patient_id: a.patient_id,
        patient_no,
        name,
        visit_id: a.visit_id,
        mime: a.mime.clone(),
        size_kb: (a.size_bytes + 1023) / 1024,
        dimensions: match (a.width, a.height) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => String::new(),
        },
        archive_reason: a.archive_reason.clone().unwrap_or_default(),
        msg,
    })
}

fn file_response(bytes: Bytes, content_type: &str, disposition: Option<String>) -> Response {
    let mut res = bytes.into_response();
    let h = res.headers_mut();
    if let Ok(v) = header::HeaderValue::from_str(content_type) {
        h.insert(header::CONTENT_TYPE, v);
    }
    if let Some(d) = disposition.and_then(|d| header::HeaderValue::from_str(&d).ok()) {
        h.insert(header::CONTENT_DISPOSITION, d);
    }
    // A stored file is never run as a page, whatever it contains.
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(
            "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; sandbox",
        ),
    );
    res
}

/// `GET /attachments/{id}/{variant}`: `file` (original, audited), `thumb`, `preview`.
pub async fn file(
    State(state): State<AppState>,
    ctx: Ctx,
    Path((id, variant)): Path<(i64, String)>,
) -> Result {
    let variant = match variant.as_str() {
        "file" => Variant::Original,
        "thumb" => Variant::Thumb,
        "preview" => Variant::Preview,
        _ => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    };
    let mut tx = state.db.begin().await?;
    let Some(a) = att::get(&mut tx, id).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    if variant != Variant::Original && !a.is_image() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    }
    if variant == Variant::Original {
        att::record_view(&mut tx, &ctx.user, &ctx.client, &a).await?;
    }
    tx.commit().await?;
    let bytes = state.files.get(&a.storage_key, variant).await?;
    Ok(match variant {
        Variant::Original => {
            let ext = match Mime::parse(&a.mime) {
                Some(Mime::Png) => "png",
                Some(Mime::Pdf) => "pdf",
                _ => "jpg",
            };
            file_response(
                bytes,
                &a.mime,
                Some(format!("inline; filename=\"attachment-{}.{ext}\"", a.id)),
            )
        }
        _ => file_response(bytes, "image/jpeg", None),
    })
}

#[derive(Deserialize)]
pub struct ArchiveForm {
    #[serde(default)]
    reason: String,
}

/// `POST /attachments/{id}/archive` and `/restore` (D-078: never deleted).
pub async fn archive(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path((id, action)): Path<(i64, String)>,
    Form(f): Form<ArchiveForm>,
) -> Result {
    let reason = f.reason.trim();
    let arg = match action.as_str() {
        "archive" if reason.is_empty() || reason.chars().count() > 500 => {
            return Ok(see_other(
                &headers,
                &format!("/attachments/{id}?msg=reason"),
            ));
        }
        "archive" => Some(reason),
        "restore" => None,
        _ => return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    };
    let mut tx = state.db.begin().await?;
    if att::get(&mut tx, id).await?.is_none() {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    }
    att::set_archived(&mut tx, &ctx.user, &ctx.client, id, arg).await?;
    tx.commit().await?;
    let msg = if arg.is_some() {
        "archived"
    } else {
        "restored"
    };
    Ok(see_other(&headers, &format!("/attachments/{id}?msg={msg}")))
}

// --- Clinic logo (Settings) -----------------------------------------------------------------

/// `POST /settings/logo` (multipart, htmx): JPEG or PNG; returns the logo block.
pub async fn logo_upload(State(state): State<AppState>, ctx: Ctx, mut mp: Multipart) -> Result {
    let mut file = None;
    let mut remove = false;
    let mut error = None;
    loop {
        match mp.next_field().await {
            Ok(Some(field)) => match field.name() {
                Some("file") => match field.bytes().await {
                    Ok(b) => file = Some(b),
                    Err(_) => error = Some(Refused::TooLarge.message_id()),
                },
                Some("remove") => remove = true,
                _ => {}
            },
            Ok(None) => break,
            Err(_) => {
                error = Some(Refused::TooLarge.message_id());
                break;
            }
        }
    }
    if error.is_none() {
        if remove {
            let mut tx = state.db.begin().await?;
            crate::settings::set_logo(&mut tx, &ctx.user, &ctx.client, None).await?;
            tx.commit().await?;
        } else {
            match file.filter(|b| !b.is_empty()) {
                None => error = Some(Refused::Empty.message_id()),
                Some(bytes) => {
                    let probe = bytes.clone();
                    match tokio::task::spawn_blocking(move || att::process(&probe)).await? {
                        Ok(p) if p.mime.is_image() => {
                            let key = att::store(&state.files, bytes, &p).await?;
                            let mut tx = state.db.begin().await?;
                            crate::settings::set_logo(
                                &mut tx,
                                &ctx.user,
                                &ctx.client,
                                Some((&key, p.mime.as_str())),
                            )
                            .await?;
                            tx.commit().await?;
                        }
                        Ok(_) => error = Some("att-error-logo-type"),
                        Err(r) => error = Some(r.message_id()),
                    }
                }
            }
        }
    }
    let mut conn = state.db.acquire().await?;
    let block = LogoBlock::load(&mut conn, &ctx, error).await?;
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok((status, Html(block.render()?)).into_response())
}

#[derive(Template)]
#[template(path = "settings_logo.html")]
pub struct LogoBlock {
    l: Layout,
    has_logo: bool,
    /// Changes with the file, so the browser shows the new logo.
    version: String,
    error: Option<&'static str>,
}

impl LogoBlock {
    pub async fn load(
        conn: &mut PgConnection,
        ctx: &Ctx,
        error: Option<&'static str>,
    ) -> anyhow::Result<Self> {
        let logo = crate::settings::logo(conn).await?;
        Ok(Self {
            l: Layout::for_ctx(ctx),
            has_logo: logo.is_some(),
            version: logo.map(|l| l.0[..12].to_owned()).unwrap_or_default(),
            error,
        })
    }
}

/// `GET /settings/logo`: the stored logo.
pub async fn logo_file(State(state): State<AppState>, ctx: Ctx) -> Result {
    let mut conn = state.db.acquire().await?;
    let Some((key, mime)) = crate::settings::logo(&mut conn).await? else {
        return Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()));
    };
    let bytes = state.files.get(&key, Variant::Original).await?;
    Ok(file_response(bytes, &mime, None))
}
