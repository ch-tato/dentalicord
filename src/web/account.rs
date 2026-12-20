//! Home page and the user's own account: language, password, 2FA.

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;

use super::guard::{Ctx, Stage, see_other};
use super::{AppState, Layout, Result, render};
use crate::auth::{Role, totp, users};
use crate::i18n::Locale;

pub struct AttentionRow {
    pub visit_id: i64,
    pub visit_no: i64,
    pub patient: String,
    pub reasons: Vec<&'static str>,
}

pub struct UnpaidRow {
    pub href: String,
    pub number: String,
    pub patient: String,
    pub due: String,
}

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    l: Layout,
    is_admin: bool,
    attention: Vec<AttentionRow>,
    unpaid: Vec<UnpaidRow>,
    backup: super::operations::BackupState,
    letterhead_missing: bool,
}

/// Home: for Admin also the pending items (screens §5): drafts the automatic finalize
/// left open (D-080) and unpaid invoices.
pub async fn home(State(state): State<AppState>, ctx: Ctx) -> Result {
    let (mut attention, mut unpaid) = (vec![], vec![]);
    let mut letterhead_missing = false;
    let mut backup = super::operations::BackupState {
        stale: false,
        last_offsite: String::new(),
    };
    if ctx.user.is_admin() {
        let now = time::OffsetDateTime::now_utc();
        let last_run = crate::jobs::latest_due(
            crate::jobs::Every::DailyWib(crate::jobs::AUTO_FINALIZE_AT),
            now,
        );
        let mut conn = state.db.acquire().await?;
        // Criterion M6-6: the off-site backup is overdue.
        backup = super::operations::BackupState::load(&mut conn).await?;
        letterhead_missing = crate::settings::letterhead_missing(&mut conn).await?;
        attention = crate::visits::lifecycle::needs_attention(&mut conn, last_run, now)
            .await?
            .into_iter()
            .map(|a| AttentionRow {
                visit_id: a.visit_id,
                visit_no: a.visit_no,
                patient: format!("{} · {}", a.patient_no, a.name),
                reasons: a.blockers.iter().map(|b| b.message_id()).collect(),
            })
            .collect();
        unpaid = crate::billing::unpaid(&mut conn)
            .await?
            .into_iter()
            .map(|u| UnpaidRow {
                href: match u.visit_id {
                    Some(v) => format!("/visits/{v}/fee"),
                    None => format!("/patients/{}/billing", u.patient_id),
                },
                number: u.number,
                patient: format!("{} · {}", u.patient_no, u.name),
                due: crate::money::format(u.due, ctx.user.locale),
            })
            .collect();
    }
    render(&HomePage {
        l: Layout::for_ctx(&ctx),
        is_admin: ctx.user.is_admin(),
        attention,
        unpaid,
        backup,
        letterhead_missing,
    })
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    l: Layout,
    username: String,
    role_id: &'static str,
    locale: &'static str,
    totp_enabled: bool,
    /// 2FA is optional (and can be turned off) only for Assistants.
    totp_optional: bool,
    /// Unused recovery codes, when 2FA is on.
    recovery_left: Option<usize>,
    /// At or below this many unused recovery codes the page suggests new ones.
    recovery_low: bool,
    saved: bool,
    error: Option<String>,
}

/// Few enough recovery codes left that the account page suggests making new ones.
const RECOVERY_LOW_AT: usize = 3;

#[derive(Deserialize)]
pub struct SavedQuery {
    saved: Option<String>,
}

async fn account_page(state: &AppState, ctx: &Ctx, saved: bool, error: Option<&str>) -> Result {
    let tr = ctx.tr();
    let recovery_left = users::recovery_codes_left(&state.db, ctx.user.id).await?;
    render(&AccountPage {
        l: Layout::for_ctx(ctx),
        username: ctx.user.username.clone(),
        role_id: ctx.user.role.message_id(),
        locale: ctx.user.locale.code(),
        totp_enabled: ctx.user.totp_enabled,
        totp_optional: ctx.user.role == Role::Assistant,
        recovery_left,
        recovery_low: recovery_left.is_some_and(|n| n <= RECOVERY_LOW_AT),
        saved,
        error: error.map(|id| tr.t(id)),
    })
}

pub async fn page(State(state): State<AppState>, ctx: Ctx, Query(q): Query<SavedQuery>) -> Result {
    account_page(&state, &ctx, q.saved.is_some(), None).await
}

#[derive(Deserialize)]
pub struct LocaleForm {
    locale: String,
    /// The page the switch was made from (account menu); only a local path is followed.
    back: Option<String>,
}

/// A same-site path to return to: starts with one `/`, no scheme-relative `//` or `/\`.
fn local_path(p: &str) -> Option<&str> {
    let rest = p.strip_prefix('/')?;
    (!rest.starts_with('/') && !rest.starts_with('\\') && !p.contains(['\r', '\n'])).then_some(p)
}

pub async fn set_locale(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<LocaleForm>,
) -> Result {
    if let Some(locale) = Locale::parse(&f.locale) {
        users::set_locale(&state.db, ctx.user.id, locale).await?;
    }
    let to = f
        .back
        .as_deref()
        .and_then(local_path)
        .unwrap_or("/account?saved=1");
    Ok(see_other(&headers, to))
}

#[derive(Template)]
#[template(path = "password.html")]
struct PasswordPage {
    l: Layout,
    forced: bool,
    error: Option<String>,
}

fn password_page_with(ctx: &Ctx, error: Option<&str>) -> Result {
    render(&PasswordPage {
        l: Layout::for_ctx(ctx),
        forced: ctx.stage == Stage::ChangePassword,
        error: error.map(|id| ctx.tr().t(id)),
    })
}

pub async fn password_page(ctx: Ctx) -> Result {
    password_page_with(&ctx, None)
}

#[derive(Deserialize)]
pub struct PasswordForm {
    current: String,
    new: String,
    confirm: String,
}

pub async fn password_submit(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<PasswordForm>,
) -> Result {
    if f.new != f.confirm {
        return password_page_with(&ctx, Some("password-mismatch"));
    }
    if f.new == f.current {
        return password_page_with(&ctx, Some("password-same"));
    }
    let changed = users::change_own_password(
        &state.db,
        ctx.user.id,
        &ctx.session.token_hash,
        &ctx.client,
        &f.current,
        &f.new,
    )
    .await?;
    match changed {
        Ok(()) => Ok(see_other(&headers, "/account?saved=1")),
        Err(None) => password_page_with(&ctx, Some("password-wrong-current")),
        Err(Some(p)) => password_page_with(&ctx, Some(p.message_id())),
    }
}

#[derive(Template)]
#[template(path = "totp_setup.html")]
struct TotpSetupPage {
    l: Layout,
    forced: bool,
    qr_png_base64: String,
    secret: String,
    error: Option<String>,
}

async fn totp_setup_page(state: &AppState, ctx: &Ctx, error: Option<&str>) -> Result {
    let Some(secret) = users::begin_totp_enrolment(&state.db, &state.keys, ctx.user.id).await?
    else {
        return Ok(see_other(&HeaderMap::new(), "/account"));
    };
    render(&TotpSetupPage {
        l: Layout::for_ctx(ctx),
        forced: ctx.stage == Stage::Enrol,
        qr_png_base64: totp::qr_png_base64(&secret, &ctx.user.username)?,
        // Grouped in fours for typing into an authenticator app by hand.
        secret: secret
            .as_bytes()
            .chunks(4)
            .map(|c| String::from_utf8_lossy(c).into_owned())
            .collect::<Vec<_>>()
            .join(" "),
        error: error.map(|id| ctx.tr().t(id)),
    })
}

pub async fn totp_page(State(state): State<AppState>, ctx: Ctx) -> Result {
    totp_setup_page(&state, &ctx, None).await
}

#[derive(Template)]
#[template(path = "recovery_codes.html")]
struct RecoveryCodesPage {
    l: Layout,
    codes: Vec<String>,
    /// Where "I have saved them" leads: home after enrolment, the account page after
    /// making new codes.
    done_href: &'static str,
}

#[derive(Deserialize)]
pub struct CodeForm {
    code: String,
}

pub async fn totp_confirm(
    State(state): State<AppState>,
    ctx: Ctx,
    Form(f): Form<CodeForm>,
) -> Result {
    let codes = users::confirm_totp_enrolment(
        &state.db,
        &state.keys,
        ctx.user.id,
        &ctx.session.token_hash,
        &ctx.client,
        &f.code,
    )
    .await?;
    match codes {
        Some(codes) => {
            let mut l = Layout::for_ctx(&ctx);
            // Enrolment finished the Admin's required step; show the full menu.
            if let Some(nav) = l.nav.as_mut() {
                nav.full = !ctx.user.must_change_password;
            }
            render(&RecoveryCodesPage {
                l,
                codes,
                done_href: "/",
            })
        }
        None => totp_setup_page(&state, &ctx, Some("totp-invalid")).await,
    }
}

pub async fn totp_disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Form(f): Form<CodeForm>,
) -> Result {
    if users::disable_totp(&state.db, &state.keys, &ctx.user, &ctx.client, &f.code).await? {
        Ok(see_other(&headers, "/account?saved=1"))
    } else {
        account_page(&state, &ctx, false, Some("totp-invalid")).await
    }
}

/// A new set of recovery codes after a current authenticator code (D-098); the codes are
/// shown once, like at enrolment.
pub async fn recovery_regenerate(
    State(state): State<AppState>,
    ctx: Ctx,
    Form(f): Form<CodeForm>,
) -> Result {
    let codes =
        users::regenerate_recovery_codes(&state.db, &state.keys, ctx.user.id, &ctx.client, &f.code)
            .await?;
    match codes {
        Some(codes) => render(&RecoveryCodesPage {
            l: Layout::for_ctx(&ctx),
            codes,
            done_href: "/account",
        }),
        None => account_page(&state, &ctx, false, Some("totp-invalid")).await,
    }
}
