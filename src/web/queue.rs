//! Daily queue page (QUE-01–04).

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::patients::date_text;
use super::{AppState, Layout, Result, error_page_tr, render};
use crate::patients::identity::{Insurance, today_wib};
use crate::queue::{self, ActOutcome, Action, AddOutcome, Channel};

pub struct Row {
    pub id: i64,
    pub queue_no: i32,
    pub patient_id: i64,
    pub patient_no: String,
    pub name: String,
    pub channel_id: &'static str,
    pub status_id: &'static str,
    pub status_css: &'static str,
    pub insurance: &'static str,
    pub actions: Vec<(&'static str, &'static str)>,
}

#[derive(Template)]
#[template(path = "queue.html")]
struct QueuePage {
    l: Layout,
    date: String,
    rows: Vec<Row>,
    msg: String,
    msg_ok: bool,
}

#[derive(Template)]
#[template(path = "queue_table.html")]
struct QueueTable {
    l: Layout,
    rows: Vec<Row>,
}

async fn rows(state: &AppState, ctx: &Ctx) -> anyhow::Result<Vec<Row>> {
    let mut conn = state.db.acquire().await?;
    let is_admin = ctx.user.is_admin();
    Ok(queue::list(&mut conn, today_wib())
        .await?
        .into_iter()
        .map(|e| Row {
            id: e.id,
            queue_no: e.queue_no,
            patient_id: e.patient_id,
            patient_no: e.patient_no,
            name: match e.pronoun {
                Some(p) => format!("{} {}", p.code(), e.full_name),
                None => e.full_name,
            },
            channel_id: e.channel.message_id(),
            status_id: e.status.message_id(),
            status_css: e.status.css(),
            insurance: e.visit_insurance.code(),
            actions: Action::available(e.status, is_admin)
                .into_iter()
                .map(|a| (a.code(), a.message_id()))
                .collect(),
        })
        .collect())
}

#[derive(Deserialize)]
pub struct MsgQuery {
    msg: Option<String>,
}

pub async fn page(State(state): State<AppState>, ctx: Ctx, Query(q): Query<MsgQuery>) -> Result {
    let tr = ctx.tr();
    let (msg, msg_ok) = match q.msg.as_deref() {
        Some("added") => (tr.t("queue-msg-added"), true),
        Some("status") => (tr.t("queue-msg-wrong-status"), false),
        _ => (String::new(), true),
    };
    render(&QueuePage {
        rows: rows(&state, &ctx).await?,
        l: Layout::for_ctx(&ctx),
        date: date_text(today_wib()),
        msg,
        msg_ok,
    })
}

/// `GET /queue/table`: the table only, polled by the page.
pub async fn table(State(state): State<AppState>, ctx: Ctx) -> Result {
    render(&QueueTable {
        rows: rows(&state, &ctx).await?,
        l: Layout::for_ctx(&ctx),
    })
}

#[derive(Deserialize)]
pub struct AddForm {
    patient_id: i64,
    channel: String,
    insurance: String,
}

pub async fn add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<AddForm>,
) -> Result {
    let (Some(channel), Some(insurance)) =
        (Channel::parse(&f.channel), Insurance::parse(&f.insurance))
    else {
        return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr()));
    };
    let mut tx = state.db.begin().await?;
    let out = queue::add(
        &mut tx,
        &ctx.user,
        &ctx.client,
        today_wib(),
        f.patient_id,
        channel,
        insurance,
    )
    .await?;
    match out {
        AddOutcome::Added { .. } => {
            tx.commit().await?;
            Ok(see_other(&headers, "/queue?msg=added"))
        }
        AddOutcome::AlreadyQueued => Ok(see_other(
            &headers,
            &format!("/patients/{}?msg=already_queued", f.patient_id),
        )),
        AddOutcome::Archived | AddOutcome::NotFound => {
            Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr()))
        }
    }
}

#[derive(Deserialize)]
pub struct ActForm {
    action: String,
}

pub async fn act(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ActForm>,
) -> Result {
    let Some(action) = Action::parse(&f.action) else {
        return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr()));
    };
    let mut tx = state.db.begin().await?;
    match queue::act(&mut tx, &ctx.user, &ctx.client, id, action).await? {
        ActOutcome::Done(_) => {
            tx.commit().await?;
            Ok(see_other(&headers, "/queue"))
        }
        ActOutcome::WrongStatus => Ok(see_other(&headers, "/queue?msg=status")),
        ActOutcome::Forbidden => Ok(error_page_tr(StatusCode::FORBIDDEN, ctx.tr())),
        ActOutcome::NotFound => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    }
}
