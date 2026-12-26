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
use crate::visits::OpenOutcome;

pub struct Row {
    pub id: i64,
    pub queue_no: i32,
    pub patient_id: i64,
    pub patient_no: String,
    pub name: String,
    pub channel_id: &'static str,
    pub status_id: &'static str,
    pub status_css: &'static str,
    pub insurance_id: &'static str,
    pub actions: Vec<(&'static str, &'static str)>,
    /// Admin: the visit opened from this entry.
    pub visit_id: Option<i64>,
    /// The one row whose main button is solid: the next thing to do in the queue.
    pub next: bool,
}

/// Which entry comes next: a called patient to start (Admin), then the visit in progress
/// (Admin), then the next patient to call.
fn next_entry(entries: &[queue::Entry], is_admin: bool) -> Option<i64> {
    let first = |s: queue::Status| entries.iter().find(|e| e.status == s).map(|e| e.id);
    let treated = if is_admin {
        first(queue::Status::Called).or_else(|| first(queue::Status::InTreatment))
    } else {
        None
    };
    treated.or_else(|| first(queue::Status::Waiting))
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
    let entries = queue::list(&mut conn, today_wib()).await?;
    let ids: Vec<i64> = entries.iter().map(|e| e.id).collect();
    let visits: Vec<(i64, i64)> = if is_admin {
        sqlx::query!(
            r#"SELECT queue_entry_id AS "q!", id FROM visit WHERE queue_entry_id = ANY($1)"#,
            &ids
        )
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .map(|r| (r.q, r.id))
        .collect()
    } else {
        vec![]
    };
    let next = next_entry(&entries, is_admin);
    Ok(entries
        .into_iter()
        .map(|e| Row {
            id: e.id,
            next: next == Some(e.id),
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
            insurance_id: e.visit_insurance.message_id(),
            actions: Action::available(e.status, is_admin)
                .into_iter()
                .map(|a| (a.code(), a.message_id()))
                .collect(),
            visit_id: visits.iter().find(|(q, _)| *q == e.id).map(|(_, v)| *v),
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
        // "Start treatment" opens the visit and goes there (D-075).
        ActOutcome::Done(_) if action == Action::Start => {
            match super::visits::open_from_queue(&mut tx, &ctx, id).await? {
                OpenOutcome::Opened { visit_id, .. } => {
                    tx.commit().await?;
                    Ok(see_other(
                        &headers,
                        &format!("/visits/{visit_id}/anamnesis?msg=opened"),
                    ))
                }
                OpenOutcome::Forbidden => Ok(error_page_tr(StatusCode::FORBIDDEN, ctx.tr())),
                _ => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
            }
        }
        ActOutcome::Done(_) => {
            tx.commit().await?;
            Ok(see_other(&headers, "/queue"))
        }
        ActOutcome::WrongStatus => Ok(see_other(&headers, "/queue?msg=status")),
        ActOutcome::Forbidden => Ok(error_page_tr(StatusCode::FORBIDDEN, ctx.tr())),
        ActOutcome::NotFound => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    }
}

impl Row {
    /// The action shown as a button: open the visit in progress, else the first action
    /// that moves the entry on.
    pub fn main_action(&self) -> Option<&(&'static str, &'static str)> {
        if self.visit_id.is_some() && self.status_css == "in-treatment" {
            return None;
        }
        self.actions
            .iter()
            .find(|(code, _)| matches!(*code, "call" | "start"))
    }

    /// The rest, behind the "more" button.
    pub fn other_actions(&self) -> Vec<(&'static str, &'static str)> {
        let main = self.main_action().map(|a| a.0);
        self.actions
            .iter()
            .filter(|a| Some(a.0) != main)
            .copied()
            .collect()
    }
}
