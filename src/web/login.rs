//! Login, second factor and logout pages.

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::guard::{
    Ctx, LOGIN_CSRF_COOKIE, SESSION_COOKIE, clear_cookie, cookie, see_other, set_cookie,
};
use super::{AppState, Layout, Result, render};
use crate::auth::login::{self, Outcome, SecondFactor};
use crate::auth::{ClientInfo, session};
use crate::i18n::{Locale, Tr};

#[derive(Template)]
#[template(path = "login.html")]
struct LoginPage {
    l: Layout,
    username: String,
    error: Option<String>,
}

#[derive(Deserialize)]
pub struct LoginQuery {
    locked: Option<String>,
}

fn public_tr(headers: &HeaderMap) -> Tr {
    Tr::new(Locale::from_accept_language(
        headers
            .get(header::ACCEPT_LANGUAGE)
            .and_then(|v| v.to_str().ok()),
    ))
}

fn login_page(tr: Tr, csrf: String, username: String, error: Option<&str>) -> Result {
    render(&LoginPage {
        l: Layout::public(tr, csrf),
        username,
        error: error.map(|id| tr.t(id)),
    })
}

pub async fn page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<LoginQuery>,
) -> Result {
    if let Some(token) = cookie(&headers, SESSION_COOKIE)
        && session::load(&state.db, &token).await?.is_some()
    {
        return Ok(see_other(&headers, "/"));
    }
    let csrf = cookie(&headers, LOGIN_CSRF_COOKIE)
        .filter(|c| c.len() == 43)
        .unwrap_or_else(session::random_token);
    let error = q.locked.is_some().then_some("login-locked");
    let mut res = login_page(public_tr(&headers), csrf.clone(), String::new(), error)?;
    res.headers_mut().append(
        header::SET_COOKIE,
        set_cookie(LOGIN_CSRF_COOKIE, &csrf, Some(3600)),
    );
    Ok(res)
}

#[derive(Deserialize)]
pub struct LoginForm {
    username: String,
    password: String,
}

pub async fn submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    client: ClientInfo,
    Form(f): Form<LoginForm>,
) -> Result {
    let tr = public_tr(&headers);
    let csrf = cookie(&headers, LOGIN_CSRF_COOKIE).unwrap_or_default();
    match login::password_step(&state.db, &client, &f.username, &f.password).await? {
        Outcome::Session { token, mfa_pending } => {
            let mut res = see_other(&headers, if mfa_pending { "/login/2fa" } else { "/" });
            let h = res.headers_mut();
            h.append(header::SET_COOKIE, set_cookie(SESSION_COOKIE, &token, None));
            h.append(header::SET_COOKIE, clear_cookie(LOGIN_CSRF_COOKIE));
            Ok(res)
        }
        Outcome::Invalid => login_page(tr, csrf, f.username, Some("login-invalid")),
        Outcome::Locked => login_page(tr, csrf, f.username, Some("login-locked")),
    }
}

#[derive(Template)]
#[template(path = "login_2fa.html")]
struct SecondFactorPage {
    l: Layout,
    error: Option<String>,
}

pub async fn second_factor_page(ctx: Ctx) -> Result {
    render(&SecondFactorPage {
        l: Layout::for_ctx(&ctx),
        error: None,
    })
}

#[derive(Deserialize)]
pub struct CodeForm {
    code: String,
}

pub async fn second_factor_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<CodeForm>,
) -> Result {
    let outcome = login::second_factor(
        &state.db,
        &state.keys,
        &ctx.client,
        ctx.user.id,
        &ctx.session.token_hash,
        &f.code,
    )
    .await?;
    match outcome {
        SecondFactor::Passed => Ok(see_other(&headers, "/")),
        SecondFactor::Invalid => render(&SecondFactorPage {
            error: Some(ctx.tr().t("login-2fa-invalid")),
            l: Layout::for_ctx(&ctx),
        }),
        SecondFactor::Locked => {
            let mut res = see_other(&headers, "/login?locked=1");
            res.headers_mut()
                .append(header::SET_COOKIE, clear_cookie(SESSION_COOKIE));
            Ok(res)
        }
    }
}

pub async fn logout(State(state): State<AppState>, headers: HeaderMap, ctx: Ctx) -> Result {
    login::logout(&state.db, &ctx.client, ctx.user.id, &ctx.session.token_hash).await?;
    let mut res: Response = see_other(&headers, "/login").into_response();
    res.headers_mut()
        .append(header::SET_COOKIE, clear_cookie(SESSION_COOKIE));
    Ok(res)
}
