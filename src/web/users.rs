//! User administration (Admin only, AUTH-04).

use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::{AppState, Layout, Result, error_page_tr, render};
use crate::auth::users::{self, AdminChangeError, NewUser};
use crate::auth::{Role, User};

pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role_id: &'static str,
    pub is_active: bool,
    pub totp_enabled: bool,
    pub is_assistant: bool,
    pub is_self: bool,
}

#[derive(Template)]
#[template(path = "users.html")]
struct UsersPage {
    l: Layout,
    users: Vec<UserRow>,
}

fn row(u: User, me: i64) -> UserRow {
    UserRow {
        id: u.id,
        role_id: u.role.message_id(),
        is_assistant: u.role == Role::Assistant,
        is_self: u.id == me,
        username: u.username,
        display_name: u.display_name,
        is_active: u.is_active,
        totp_enabled: u.totp_enabled,
    }
}

pub async fn list(State(state): State<AppState>, ctx: Ctx) -> Result {
    let users = users::list(&state.db)
        .await?
        .into_iter()
        .map(|u| row(u, ctx.user.id))
        .collect();
    render(&UsersPage {
        l: Layout::for_ctx(&ctx),
        users,
    })
}

#[derive(Template)]
#[template(path = "user_new.html")]
struct NewUserPage {
    l: Layout,
    username: String,
    display_name: String,
    role: String,
    error: Option<String>,
}

pub async fn new_page(ctx: Ctx) -> Result {
    render(&NewUserPage {
        l: Layout::for_ctx(&ctx),
        username: String::new(),
        display_name: String::new(),
        role: "assistant".into(),
        error: None,
    })
}

#[derive(Deserialize)]
pub struct NewUserForm {
    username: String,
    display_name: String,
    role: String,
    password: String,
}

pub async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<NewUserForm>,
) -> Result {
    let Some(role) = Role::parse(&f.role) else {
        return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr()));
    };
    let mut conn = state.db.acquire().await?;
    let created = users::create(
        &mut conn,
        Some(ctx.user.id),
        &ctx.client,
        &NewUser {
            username: &f.username,
            display_name: &f.display_name,
            role,
            password: &f.password,
            must_change_password: true,
        },
    )
    .await?;
    match created {
        Ok(_) => Ok(see_other(&headers, "/users")),
        Err(e) => render(&NewUserPage {
            error: Some(ctx.tr().t(e.message_id())),
            l: Layout::for_ctx(&ctx),
            username: f.username,
            display_name: f.display_name,
            role: f.role,
        }),
    }
}

fn admin_change_error(ctx: &Ctx, e: AdminChangeError) -> super::Result {
    Ok(match e {
        AdminChangeError::NotFound => error_page_tr(StatusCode::NOT_FOUND, ctx.tr()),
        // The pages never offer these; only a hand-made request gets here.
        AdminChangeError::NotAssistant | AdminChangeError::OwnAccount => {
            error_page_tr(StatusCode::FORBIDDEN, ctx.tr())
        }
        AdminChangeError::Password(_) => error_page_tr(StatusCode::BAD_REQUEST, ctx.tr()),
    })
}

#[derive(Deserialize)]
pub struct ActiveForm {
    active: String,
}

pub async fn set_active(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ActiveForm>,
) -> Result {
    let active = f.active == "true";
    match users::set_active(&state.db, ctx.user.id, &ctx.client, id, active).await? {
        Ok(()) => Ok(see_other(&headers, "/users")),
        Err(e) => admin_change_error(&ctx, e),
    }
}

#[derive(Template)]
#[template(path = "user_password.html")]
struct ResetPasswordPage {
    l: Layout,
    id: i64,
    display_name: String,
    error: Option<String>,
}

async fn reset_page(state: &AppState, ctx: &Ctx, id: i64, error: Option<&str>) -> Result {
    match users::by_id(&state.db, id).await? {
        Some(u) if u.role == Role::Assistant => render(&ResetPasswordPage {
            l: Layout::for_ctx(ctx),
            id,
            display_name: u.display_name,
            error: error.map(|e| ctx.tr().t(e)),
        }),
        Some(_) => Ok(error_page_tr(StatusCode::FORBIDDEN, ctx.tr())),
        None => Ok(error_page_tr(StatusCode::NOT_FOUND, ctx.tr())),
    }
}

pub async fn password_page(State(state): State<AppState>, ctx: Ctx, Path(id): Path<i64>) -> Result {
    reset_page(&state, &ctx, id, None).await
}

#[derive(Deserialize)]
pub struct ResetForm {
    password: String,
}

pub async fn password_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<ResetForm>,
) -> Result {
    match users::reset_assistant_password(&state.db, ctx.user.id, &ctx.client, id, &f.password)
        .await?
    {
        Ok(()) => Ok(see_other(&headers, "/users")),
        Err(AdminChangeError::Password(p)) => {
            reset_page(&state, &ctx, id, Some(p.message_id())).await
        }
        Err(e) => admin_change_error(&ctx, e),
    }
}
