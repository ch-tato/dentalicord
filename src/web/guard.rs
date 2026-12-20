//! Per-route access control: session, login stage, role and CSRF.
//!
//! Every route declares an [`Access`] in the route table; there is no unguarded route.
//! A request passes only if its session is valid and has finished every required step
//! (second factor, Admin 2FA enrolment, forced password change) unless the route is the
//! page for that step.

use std::net::SocketAddr;

use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use super::AppState;
use crate::auth::session::{self, Session};
use crate::auth::{ClientInfo, User};
use crate::i18n::Tr;

pub const SESSION_COOKIE: &str = "dc_session";
/// Double-submit token for the login form, which has no session yet.
pub const LOGIN_CSRF_COOKIE: &str = "dc_login_csrf";
pub const CSRF_FIELD: &str = "csrf";
pub const CSRF_HEADER: &str = "x-csrf-token";
/// Forms are small; uploads (later) get their own limit.
const FORM_LIMIT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// No session needed.
    Public,
    /// Any session, at any login stage (logout).
    Session,
    /// A session waiting for its second factor.
    SecondFactor,
    /// 2FA enrolment: required for Admins without 2FA, optional for others.
    Enrol,
    /// Own password change: forced after an Admin set the password.
    ChangePassword,
    /// Any fully signed-in user.
    User,
    /// Admin only.
    Admin,
}

/// How far a session has got through login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    SecondFactor,
    Enrol,
    ChangePassword,
    Full,
}

pub fn stage(session: &Session, user: &User) -> Stage {
    if user.totp_enabled && !session.mfa_passed {
        Stage::SecondFactor
    } else if user.is_admin() && !user.totp_enabled {
        Stage::Enrol
    } else if user.must_change_password {
        Stage::ChangePassword
    } else {
        Stage::Full
    }
}

enum Decision {
    Allow,
    Redirect(&'static str),
    Forbidden,
}

fn decide(access: Access, stage: Stage, user: &User) -> Decision {
    use Decision::*;
    match (access, stage) {
        (Access::Public | Access::Session, _) => Allow,
        (Access::SecondFactor, Stage::SecondFactor) => Allow,
        (Access::SecondFactor, _) => Redirect("/"),
        (_, Stage::SecondFactor) => Redirect("/login/2fa"),
        (Access::Enrol, Stage::Enrol | Stage::Full) => Allow,
        (_, Stage::Enrol) => Redirect("/account/2fa"),
        (Access::ChangePassword, Stage::ChangePassword | Stage::Full) => Allow,
        (_, Stage::ChangePassword) => Redirect("/account/password"),
        (Access::Admin, Stage::Full) if !user.is_admin() => Forbidden,
        (Access::Admin | Access::User, Stage::Full) => Allow,
    }
}

/// The signed-in user of a guarded request.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub user: User,
    pub session: Session,
    pub client: ClientInfo,
    pub stage: Stage,
    pub path: String,
}

impl Ctx {
    pub fn tr(&self) -> Tr {
        Tr::new(self.user.locale)
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Ctx {
    type Rejection = StatusCode;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        // Only missing when a handler is mounted under `Access::Public` by mistake.
        parts
            .extensions
            .get::<Ctx>()
            .cloned()
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

/// Client details for audit entries: client address (see [`super::proxy`]) and a
/// truncated User-Agent.
pub fn client_info(headers: &HeaderMap, peer: Option<SocketAddr>) -> ClientInfo {
    ClientInfo {
        ip: super::proxy::client_ip(headers, peer.map(|p| p.ip())).map(|ip| ip.to_string()),
        user_agent: headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.chars().take(256).collect()),
    }
}

impl<S: Send + Sync> FromRequestParts<S> for ClientInfo {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0);
        Ok(client_info(&parts.headers, peer))
    }
}

pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_owned())
}

/// `Secure; HttpOnly; SameSite=Strict`, whole site. `max_age` None = browser session.
pub fn set_cookie(name: &str, value: &str, max_age: Option<i64>) -> HeaderValue {
    let age = max_age
        .map(|a| format!("; Max-Age={a}"))
        .unwrap_or_default();
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly; Secure; SameSite=Strict{age}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

pub fn clear_cookie(name: &str) -> HeaderValue {
    set_cookie(name, "", Some(0))
}

/// Redirect that also works for htmx requests (which would otherwise swap the target page).
pub fn see_other(headers: &HeaderMap, to: &str) -> Response {
    if headers.contains_key("hx-request") {
        let mut r = StatusCode::NO_CONTENT.into_response();
        if let Ok(v) = HeaderValue::from_str(to) {
            r.headers_mut().insert("hx-redirect", v);
        }
        r
    } else {
        Redirect::to(to).into_response()
    }
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// The CSRF token sent with an unsafe request: the `X-CSRF-Token` header (htmx) or the
/// `csrf` form field. The body is buffered and handed on unchanged.
async fn submitted_csrf(req: Request) -> Result<(Option<String>, Request), Response> {
    if let Some(v) = req.headers().get(CSRF_HEADER).and_then(|v| v.to_str().ok()) {
        let v = v.to_owned();
        return Ok((Some(v), req));
    }
    // Uploads send the header (htmx); their bodies are never buffered here.
    let is_multipart = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("multipart/"));
    if is_multipart {
        return Ok((None, req));
    }
    let (parts, body) = req.into_parts();
    let bytes = to_bytes(body, FORM_LIMIT)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE.into_response())?;
    let token = form_urlencoded::parse(&bytes)
        .find(|(k, _)| k == CSRF_FIELD)
        .map(|(_, v)| v.into_owned());
    Ok((token, Request::from_parts(parts, Body::from(bytes))))
}

fn is_safe(m: &Method) -> bool {
    matches!(*m, Method::GET | Method::HEAD | Method::OPTIONS)
}

pub async fn guard(
    State((state, access)): State<(AppState, Access)>,
    mut req: Request,
    next: Next,
) -> Response {
    let unsafe_method = !is_safe(req.method());
    if access == Access::Public {
        if unsafe_method {
            let expected = cookie(req.headers(), LOGIN_CSRF_COOKIE);
            let (got, r) = match submitted_csrf(req).await {
                Ok(x) => x,
                Err(resp) => return resp,
            };
            match (expected, got) {
                (Some(e), Some(g)) if constant_time_eq(&e, &g) => req = r,
                _ => return super::error_page(StatusCode::FORBIDDEN),
            }
        }
        return next.run(req).await;
    }

    let Some(token) = cookie(req.headers(), SESSION_COOKIE) else {
        return see_other(req.headers(), "/login");
    };
    let loaded = match session::load(&state.db, &token).await {
        Ok(x) => x,
        Err(e) => {
            tracing::error!(error = %e, "session lookup failed");
            return super::error_page(StatusCode::INTERNAL_SERVER_ERROR);
        }
    };
    let Some((session, user)) = loaded else {
        let mut r = see_other(req.headers(), "/login");
        r.headers_mut()
            .append(header::SET_COOKIE, clear_cookie(SESSION_COOKIE));
        return r;
    };
    let stage = stage(&session, &user);
    match decide(access, stage, &user) {
        Decision::Allow => {}
        Decision::Redirect(to) => return see_other(req.headers(), to),
        Decision::Forbidden => {
            return super::error_page_tr(StatusCode::FORBIDDEN, Tr::new(user.locale));
        }
    }
    if unsafe_method {
        let (got, r) = match submitted_csrf(req).await {
            Ok(x) => x,
            Err(resp) => return resp,
        };
        if !got.is_some_and(|g| constant_time_eq(&g, &session.csrf_token)) {
            return super::error_page_tr(StatusCode::FORBIDDEN, Tr::new(user.locale));
        }
        req = r;
    }
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let client = client_info(req.headers(), peer);
    let path = req.uri().path().to_owned();
    req.extensions_mut().insert(Ctx {
        user,
        session,
        client,
        stage,
        path,
    });
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Role;
    use crate::i18n::Locale;

    fn user(role: Role, totp: bool, must_change: bool) -> User {
        User {
            id: 1,
            username: "u".into(),
            display_name: "U".into(),
            role,
            must_change_password: must_change,
            totp_enabled: totp,
            locale: Locale::Id,
            is_active: true,
        }
    }

    fn sess(mfa: bool) -> Session {
        Session {
            token_hash: vec![],
            mfa_passed: mfa,
            csrf_token: String::new(),
        }
    }

    #[test]
    fn stages_come_in_order() {
        let admin_new = user(Role::Admin, false, false);
        assert_eq!(stage(&sess(true), &admin_new), Stage::Enrol);
        let admin = user(Role::Admin, true, true);
        assert_eq!(stage(&sess(false), &admin), Stage::SecondFactor);
        assert_eq!(stage(&sess(true), &admin), Stage::ChangePassword);
        // Assistants may skip 2FA.
        assert_eq!(
            stage(&sess(true), &user(Role::Assistant, false, false)),
            Stage::Full
        );
    }

    #[test]
    fn cookie_parsing() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_static("a=1; dc_session=xyz"),
        );
        assert_eq!(cookie(&h, SESSION_COOKIE).as_deref(), Some("xyz"));
        assert_eq!(cookie(&h, "b"), None);
    }
}
