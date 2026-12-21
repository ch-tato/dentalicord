//! HTTP layer.

mod account;
mod attachments;
mod billing;
mod catalogue;
mod documents;
pub mod guard;
mod login;
mod operations;
pub mod patients;
pub mod proxy;
mod queue;
mod search;
mod settings;
mod users;
mod visit_finish;
pub mod visits;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use askama::Template;
use axum::Router;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{MethodRouter, get, post};
use sqlx::PgPool;

use crate::crypto::Keyring;
use crate::db;
use crate::files::Files;
use crate::i18n::{Locale, Tr};
pub use guard::{Access, Ctx};

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    pub keys: Arc<Keyring>,
    pub files: Files,
}

/// One route: method, path, who may use it, handler.
pub struct RouteDef {
    pub method: Method,
    pub path: &'static str,
    pub access: Access,
    handler: MethodRouter<AppState>,
}

fn r(
    method: Method,
    path: &'static str,
    access: Access,
    handler: MethodRouter<AppState>,
) -> RouteDef {
    RouteDef {
        method,
        path,
        access,
        handler,
    }
}

/// Every route of the app. The router is built only from this table, so a route cannot
/// exist without a declared [`Access`].
pub fn routes() -> Vec<RouteDef> {
    use Access::*;
    use Method as M;
    vec![
        // Public by design: reveals only up/down.
        r(M::GET, "/healthz", Public, get(healthz)),
        r(M::GET, "/static/app.css", Public, get(app_css)),
        r(M::GET, "/static/app.js", Public, get(app_js)),
        r(M::GET, "/static/htmx-2.0.11.min.js", Public, get(htmx_js)),
        r(
            M::GET,
            "/static/fonts/source-serif-4-latin.woff2",
            Public,
            get(font_serif),
        ),
        r(
            M::GET,
            "/static/fonts/inter-latin.woff2",
            Public,
            get(font_sans),
        ),
        // Installable app (OPS-08, D-055): manifest and icons, no service worker.
        r(M::GET, "/manifest.webmanifest", Public, get(manifest)),
        r(M::GET, "/static/icon.svg", Public, get(icon_svg)),
        r(M::GET, "/static/icon-192.png", Public, get(icon_192)),
        r(M::GET, "/static/icon-512.png", Public, get(icon_512)),
        r(
            M::GET,
            "/static/icon-maskable-512.png",
            Public,
            get(icon_maskable),
        ),
        r(M::GET, "/login", Public, get(login::page)),
        r(M::POST, "/login", Public, post(login::submit)),
        r(
            M::GET,
            "/login/2fa",
            SecondFactor,
            get(login::second_factor_page),
        ),
        r(
            M::POST,
            "/login/2fa",
            SecondFactor,
            post(login::second_factor_submit),
        ),
        r(M::POST, "/logout", Session, post(login::logout)),
        r(M::GET, "/", User, get(account::home)),
        r(M::GET, "/account", User, get(account::page)),
        r(M::POST, "/account/locale", User, post(account::set_locale)),
        r(
            M::GET,
            "/account/password",
            ChangePassword,
            get(account::password_page),
        ),
        r(
            M::POST,
            "/account/password",
            ChangePassword,
            post(account::password_submit),
        ),
        r(M::GET, "/account/2fa", Enrol, get(account::totp_page)),
        r(M::POST, "/account/2fa", Enrol, post(account::totp_confirm)),
        r(
            M::POST,
            "/account/2fa/disable",
            User,
            post(account::totp_disable),
        ),
        r(
            M::POST,
            "/account/recovery-codes",
            User,
            post(account::recovery_regenerate),
        ),
        r(M::GET, "/users", Admin, get(users::list)),
        r(M::GET, "/users/new", Admin, get(users::new_page)),
        r(M::POST, "/users", Admin, post(users::create)),
        r(
            M::POST,
            "/users/{id}/active",
            Admin,
            post(users::set_active),
        ),
        r(
            M::GET,
            "/users/{id}/password",
            Admin,
            get(users::password_page),
        ),
        r(
            M::POST,
            "/users/{id}/password",
            Admin,
            post(users::password_submit),
        ),
        r(M::GET, "/patients", User, get(patients::list)),
        r(M::POST, "/patients", User, post(patients::create)),
        // Search terms travel in the body: a NIK, BPJS or phone number must not end up in
        // a URL (browser history, proxy logs; D-050).
        r(M::POST, "/patients/search", User, post(patients::search)),
        r(M::POST, "/patients/results", User, post(patients::results)),
        r(M::GET, "/patients/new", User, get(patients::new_page)),
        r(M::GET, "/patients/{id}", User, get(patients::overview)),
        r(
            M::GET,
            "/patients/{id}/edit",
            User,
            get(patients::edit_page),
        ),
        r(
            M::POST,
            "/patients/{id}/edit",
            User,
            post(patients::edit_submit),
        ),
        r(
            M::GET,
            "/patients/{id}/versions",
            Admin,
            get(patients::versions),
        ),
        r(
            M::GET,
            "/patients/{id}/versions/{vid}",
            Admin,
            get(patients::version),
        ),
        r(
            M::POST,
            "/patients/{id}/allergies",
            Admin,
            post(patients::allergy_add),
        ),
        r(
            M::POST,
            "/patients/{id}/allergies/{aid}/end",
            Admin,
            post(patients::allergy_end),
        ),
        r(
            M::POST,
            "/patients/{id}/allergy-status",
            Admin,
            post(patients::allergy_status),
        ),
        r(
            M::POST,
            "/patients/{id}/archive",
            Admin,
            post(patients::archive),
        ),
        r(
            M::POST,
            "/patients/{id}/restore",
            Admin,
            post(patients::restore),
        ),
        r(
            M::POST,
            "/patients/{id}/merge",
            Admin,
            post(patients::merge),
        ),
        r(M::GET, "/corrections", Admin, get(patients::corrections)),
        r(
            M::GET,
            "/corrections/{id}",
            Admin,
            get(patients::correction),
        ),
        r(
            M::POST,
            "/corrections/{id}",
            Admin,
            post(patients::decide_correction),
        ),
        r(
            M::GET,
            "/regions/{level}",
            User,
            get(patients::region_options),
        ),
        r(M::GET, "/privacy", User, get(patients::privacy)),
        // Global search (M5c, D-099): groups are filtered by role inside.
        r(M::GET, "/search", User, get(search::search_page)),
        r(M::POST, "/search", User, post(search::results)),
        r(M::POST, "/search/suggest", User, post(search::suggest)),
        r(M::GET, "/queue", User, get(queue::page)),
        r(M::GET, "/queue/table", User, get(queue::table)),
        r(M::POST, "/queue", User, post(queue::add)),
        r(M::POST, "/queue/{id}", User, post(queue::act)),
        r(M::GET, "/operations", Admin, get(operations::page)),
        r(
            M::GET,
            "/operations/print/{doc}",
            Admin,
            get(operations::print),
        ),
        r(M::GET, "/audit", Admin, get(operations::audit)),
        r(M::GET, "/settings", Admin, get(settings::page)),
        r(M::POST, "/settings", Admin, post(settings::save)),
        r(M::GET, "/settings/codes", Admin, get(settings::codes)),
        r(
            M::POST,
            "/settings/codes/{set}/{code}",
            Admin,
            post(settings::code_save),
        ),
        r(M::GET, "/settings/logo", Admin, get(attachments::logo_file)),
        r(
            M::POST,
            "/settings/logo",
            Admin,
            post(attachments::logo_upload)
                .layer(DefaultBodyLimit::max(attachments::UPLOAD_BODY_LIMIT)),
        ),
        // Visits (M3): Admin only, every route (criterion M3-1).
        r(
            M::POST,
            "/patients/{id}/visits",
            Admin,
            post(visits::start_from_patient),
        ),
        r(M::GET, "/visits/{id}", Admin, get(visits::open_existing)),
        r(
            M::GET,
            "/visits/{id}/anamnesis",
            Admin,
            get(visits::anamnesis_page),
        ),
        r(
            M::POST,
            "/visits/{id}/anamnesis",
            Admin,
            post(visits::anamnesis_save),
        ),
        r(
            M::GET,
            "/visits/{id}/extraoral",
            Admin,
            get(visits::extraoral_page),
        ),
        r(
            M::POST,
            "/visits/{id}/extraoral",
            Admin,
            post(visits::extraoral_save),
        ),
        r(
            M::GET,
            "/visits/{id}/intraoral",
            Admin,
            get(visits::intraoral_get),
        ),
        r(
            M::POST,
            "/visits/{id}/intraoral",
            Admin,
            post(visits::intraoral_save),
        ),
        r(
            M::POST,
            "/visits/{id}/teeth/{fdi}",
            Admin,
            post(visits::tooth_save),
        ),
        r(
            M::POST,
            "/visits/{id}/teeth/{fdi}/reset",
            Admin,
            post(visits::tooth_reset),
        ),
        r(
            M::GET,
            "/visits/{id}/teeth/{fdi}/history",
            Admin,
            get(visits::tooth_history),
        ),
        r(
            M::GET,
            "/visits/{id}/attachments",
            Admin,
            get(visits::attachments_page),
        ),
        r(
            M::POST,
            "/visits/{id}/attachments",
            Admin,
            post(attachments::upload_to_visit)
                .layer(DefaultBodyLimit::max(attachments::UPLOAD_BODY_LIMIT)),
        ),
        r(
            M::GET,
            "/visits/{id}/diagnoses",
            Admin,
            get(visits::diagnoses_page),
        ),
        r(
            M::POST,
            "/visits/{id}/diagnoses",
            Admin,
            post(visits::diagnosis_add),
        ),
        r(
            M::POST,
            "/visits/{id}/diagnoses/{did}",
            Admin,
            post(visits::diagnosis_act),
        ),
        r(M::GET, "/icd10/search", Admin, get(visits::icd10_search)),
        // Visits (M4): steps 3.5–3.8, finalize, amend, revisions. Admin only.
        r(
            M::GET,
            "/visits/{id}/consent",
            Admin,
            get(visit_finish::consent_page),
        ),
        r(
            M::POST,
            "/visits/{id}/consent",
            Admin,
            post(visit_finish::consent_save),
        ),
        r(
            M::POST,
            "/visits/{id}/consent/signed",
            Admin,
            post(visit_finish::consent_signed),
        ),
        r(
            M::POST,
            "/visits/{id}/consent/scan",
            Admin,
            post(attachments::consent_scan)
                .layer(DefaultBodyLimit::max(attachments::UPLOAD_BODY_LIMIT)),
        ),
        r(
            M::GET,
            "/visits/{id}/procedures",
            Admin,
            get(visit_finish::procedures_page),
        ),
        r(
            M::POST,
            "/visits/{id}/procedures",
            Admin,
            post(visit_finish::procedure_add),
        ),
        r(
            M::POST,
            "/visits/{id}/procedures/{pid}",
            Admin,
            post(visit_finish::procedure_act),
        ),
        r(
            M::GET,
            "/icd9cm/search",
            Admin,
            get(visit_finish::icd9_search),
        ),
        r(
            M::GET,
            "/visits/{id}/prescription",
            Admin,
            get(visit_finish::prescription_page),
        ),
        r(
            M::POST,
            "/visits/{id}/prescription",
            Admin,
            post(visit_finish::prescription_add),
        ),
        r(
            M::POST,
            "/visits/{id}/prescription/{lid}",
            Admin,
            post(visit_finish::prescription_act),
        ),
        r(M::GET, "/visits/{id}/fee", Admin, get(billing::fee_page)),
        r(
            M::POST,
            "/visits/{id}/invoice",
            Admin,
            post(billing::invoice_create),
        ),
        r(
            M::GET,
            "/visits/{id}/finish",
            Admin,
            get(visit_finish::finish_page),
        ),
        r(
            M::POST,
            "/visits/{id}/plan",
            Admin,
            post(visit_finish::plan_save),
        ),
        r(
            M::POST,
            "/visits/{id}/finalize",
            Admin,
            post(visit_finish::finalize),
        ),
        r(
            M::POST,
            "/visits/{id}/amend",
            Admin,
            post(visit_finish::amend),
        ),
        r(
            M::GET,
            "/visits/{id}/revisions",
            Admin,
            get(visit_finish::revisions_page),
        ),
        r(
            M::GET,
            "/visits/{id}/revisions/{no}",
            Admin,
            get(visit_finish::revision_page),
        ),
        // Billing (M4): Admin only (criterion M4-10).
        r(M::POST, "/invoices/{id}", Admin, post(billing::invoice_act)),
        // Printing (M5): Admin only (D-030, SR-12).
        r(
            M::POST,
            "/visits/{id}/print/{kind}",
            Admin,
            post(documents::print_visit),
        ),
        r(
            M::POST,
            "/visits/{id}/sick-leave",
            Admin,
            post(documents::sick_leave),
        ),
        r(M::POST, "/invoices/{id}/nota", Admin, post(documents::nota)),
        r(M::GET, "/documents/{id}/pdf", Admin, get(documents::pdf)),
        r(
            M::GET,
            "/documents/{id}/void.pdf",
            Admin,
            get(documents::void_pdf),
        ),
        r(
            M::POST,
            "/documents/{id}/void",
            Admin,
            post(documents::void),
        ),
        r(
            M::POST,
            "/payments/{id}/void",
            Admin,
            post(billing::payment_void),
        ),
        r(
            M::POST,
            "/allocations/{id}/void",
            Admin,
            post(billing::allocation_void),
        ),
        r(
            M::GET,
            "/patients/{id}/billing",
            Admin,
            get(billing::patient_billing),
        ),
        r(
            M::POST,
            "/patients/{id}/deposits",
            Admin,
            post(billing::deposit_add),
        ),
        // Settings (M4): catalogue, drugs, templates.
        r(
            M::GET,
            "/settings/catalogue",
            Admin,
            get(catalogue::catalogue_page),
        ),
        r(
            M::POST,
            "/settings/catalogue",
            Admin,
            post(catalogue::catalogue_create),
        ),
        r(
            M::GET,
            "/settings/catalogue/{id}",
            Admin,
            get(catalogue::catalogue_item_page),
        ),
        r(
            M::POST,
            "/settings/catalogue/{id}",
            Admin,
            post(catalogue::catalogue_update),
        ),
        r(M::GET, "/settings/drugs", Admin, get(catalogue::drugs_page)),
        r(
            M::POST,
            "/settings/drugs",
            Admin,
            post(catalogue::drug_create),
        ),
        r(
            M::GET,
            "/settings/drugs/{id}",
            Admin,
            get(catalogue::drug_page),
        ),
        r(
            M::POST,
            "/settings/drugs/{id}",
            Admin,
            post(catalogue::drug_update),
        ),
        r(
            M::GET,
            "/settings/templates",
            Admin,
            get(catalogue::templates_page),
        ),
        r(
            M::POST,
            "/settings/templates",
            Admin,
            post(catalogue::template_create),
        ),
        r(
            M::GET,
            "/settings/templates/{id}",
            Admin,
            get(catalogue::template_page),
        ),
        r(
            M::POST,
            "/settings/templates/{id}",
            Admin,
            post(catalogue::template_update),
        ),
        r(
            M::POST,
            "/patients/{id}/attachments",
            Admin,
            post(attachments::upload_to_patient)
                .layer(DefaultBodyLimit::max(attachments::UPLOAD_BODY_LIMIT)),
        ),
        r(M::GET, "/attachments/{id}", Admin, get(attachments::viewer)),
        r(
            M::GET,
            "/attachments/{id}/{variant}",
            Admin,
            get(attachments::file),
        ),
        r(
            M::POST,
            "/attachments/{id}/{variant}",
            Admin,
            post(attachments::archive),
        ),
        r(
            M::GET,
            "/static/dc-odontogram.js",
            Public,
            get(odontogram_js),
        ),
    ]
}

/// The practice-local (WIB) date of an instant.
pub fn local_date(at: time::OffsetDateTime) -> time::Date {
    at.to_offset(crate::jobs::WIB).date()
}

/// `dd-mm-yyyy hh:mm` in practice-local time (WIB).
pub fn local_time_text(at: time::OffsetDateTime) -> String {
    let l = at.to_offset(crate::jobs::WIB);
    format!(
        "{} {:02}:{:02}",
        patients::date_text(l.date()),
        l.hour(),
        l.minute()
    )
}

/// All routes, each behind its access guard, plus security headers on every response.
pub fn router(state: AppState) -> Router {
    let mut router = Router::new();
    for def in routes() {
        let guarded = def.handler.route_layer(middleware::from_fn_with_state(
            (state.clone(), def.access),
            guard::guard,
        ));
        router = router.route(def.path, guarded);
    }
    router
        .fallback(|| async { error_page(StatusCode::NOT_FOUND) })
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn security_headers(req: Request, next: Next) -> Response {
    let is_static = req.uri().path().starts_with("/static/");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    // A handler may set a stricter policy (stored files).
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'self'; img-src 'self' data:; script-src 'self'; style-src 'self'; \
             frame-ancestors 'none'; form-action 'self'; base-uri 'none'; object-src 'none'",
        ));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    if !is_static {
        // Pages can show patient data: never cache them.
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    res
}

/// 200 when the database answers within 2 s, otherwise 503. Used by the container
/// health check, so a release whose app cannot reach the database is rolled back.
async fn healthz(State(state): State<AppState>) -> StatusCode {
    match tokio::time::timeout(Duration::from_secs(2), db::ping(&state.db)).await {
        Ok(Ok(())) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

fn static_file(content_type: &'static str, max_age: &'static str, body: &'static [u8]) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, max_age),
        ],
        body,
    )
        .into_response()
}

static APP_CSS: &[u8] = include_bytes!("../../web/static/app.css");
/// Page helpers (error summary).
static APP_JS: &[u8] = include_bytes!("../../web/static/app.js");
/// The odontogram component, built from `web/odontogram` (`npm run build`).
static ODONTOGRAM_JS: &[u8] = include_bytes!("../../web/static/dc-odontogram.js");
/// Self-hosted OFL fonts (Latin variable WOFF2).
static FONT_SERIF: &[u8] = include_bytes!("../../web/static/fonts/source-serif-4-latin.woff2");
static FONT_SANS: &[u8] = include_bytes!("../../web/static/fonts/inter-latin.woff2");

/// Version of the stylesheet and scripts, from their contents. Pages link them as
/// `/static/app.css?v=…`: a new build gives new URLs, so a browser never keeps an old
/// copy, and the files can be cached for a year.
pub fn asset_version() -> &'static str {
    static V: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for part in [APP_CSS, APP_JS, ODONTOGRAM_JS, FONT_SERIF, FONT_SANS] {
            h.update(part);
        }
        h.finalize()[..6]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    });
    &V
}

const VERSIONED: &str = "max-age=31536000, immutable";

async fn app_css() -> Response {
    static BODY: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
        let css = String::from_utf8_lossy(APP_CSS);
        css.replace("__ASSET_VERSION__", asset_version())
            .into_bytes()
    });
    static_file("text/css; charset=utf-8", VERSIONED, &BODY)
}

async fn font_serif() -> Response {
    static_file("font/woff2", VERSIONED, FONT_SERIF)
}

async fn font_sans() -> Response {
    static_file("font/woff2", VERSIONED, FONT_SANS)
}

async fn app_js() -> Response {
    static_file("text/javascript; charset=utf-8", VERSIONED, APP_JS)
}

async fn odontogram_js() -> Response {
    static_file("text/javascript; charset=utf-8", VERSIONED, ODONTOGRAM_JS)
}

/// Web app manifest (OPS-08). Names are not translated: "Dentalicord" is the app's name
/// in both languages.
async fn manifest() -> Response {
    static BODY: &[u8] = include_bytes!("../../web/static/manifest.webmanifest");
    static_file("application/manifest+json", "max-age=3600", BODY)
}

async fn icon_svg() -> Response {
    static B: &[u8] = include_bytes!("../../web/static/icon.svg");
    static_file("image/svg+xml", "max-age=86400", B)
}

async fn icon_192() -> Response {
    static B: &[u8] = include_bytes!("../../web/static/icon-192.png");
    static_file("image/png", "max-age=86400", B)
}

async fn icon_512() -> Response {
    static B: &[u8] = include_bytes!("../../web/static/icon-512.png");
    static_file("image/png", "max-age=86400", B)
}

async fn icon_maskable() -> Response {
    static B: &[u8] = include_bytes!("../../web/static/icon-maskable-512.png");
    static_file("image/png", "max-age=86400", B)
}

async fn htmx_js() -> Response {
    static JS: &[u8] = include_bytes!("../../web/static/vendor/htmx-2.0.11.min.js");
    static_file(
        "text/javascript; charset=utf-8",
        "max-age=31536000, immutable",
        JS,
    )
}

/// What every page template gets: translator, navigation and the CSRF token.
pub struct Layout {
    pub tr: Tr,
    pub nav: Option<Nav>,
    pub csrf: String,
}

pub struct Nav {
    pub display_name: String,
    pub is_admin: bool,
    /// False while a login step (2FA, password change) is still required: only logout shows.
    pub full: bool,
    pub path: String,
}

impl Nav {
    /// First letter of the display name, for the avatar in the account menu.
    pub fn initial(&self) -> String {
        self.display_name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default()
    }

    pub fn is_active(&self, href: &str) -> bool {
        let p = self.path.as_str();
        let prefix =
            |base: &str| p == base || p.strip_prefix(base).is_some_and(|r| r.starts_with('/'));
        match href {
            "/queue" => prefix("/queue"),
            "/patients" => prefix("/patients") || prefix("/visits") || prefix("/attachments"),
            "/corrections" => prefix("/corrections"),
            "/settings" => prefix("/settings") || prefix("/privacy"),
            "/users" => prefix("/users"),
            "/operations" => prefix("/operations") || prefix("/audit"),
            "/search" => prefix("/search"),
            "/account" => prefix("/account"),
            _ => p == href,
        }
    }
}

impl Layout {
    pub fn t(&self, id: &str) -> String {
        self.tr.t(id)
    }

    pub fn t1(&self, id: &str, name: &'static str, value: &str) -> String {
        self.tr.t1(id, name, value)
    }

    pub fn lang(&self) -> &'static str {
        self.tr.locale.code()
    }

    /// A signed-in user past every login step: the page gets the sidebar.
    pub fn full_nav(&self) -> bool {
        self.nav.as_ref().is_some_and(|n| n.full)
    }

    pub fn public(tr: Tr, csrf: String) -> Self {
        Self {
            tr,
            nav: None,
            csrf,
        }
    }

    pub fn for_ctx(ctx: &Ctx) -> Self {
        Self {
            tr: ctx.tr(),
            nav: Some(Nav {
                display_name: ctx.user.display_name.clone(),
                is_admin: ctx.user.is_admin(),
                full: ctx.stage == guard::Stage::Full,
                path: ctx.path.clone(),
            }),
            csrf: ctx.session.csrf_token.clone(),
        }
    }
}

/// An internal error: logged, shown as a generic page.
pub struct AppError(anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(e: E) -> Self {
        AppError(e.into())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        // Our errors name fields and ids, never values.
        tracing::error!(error = %self.0, "request failed");
        error_page(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

pub type Result<T = Response> = std::result::Result<T, AppError>;

pub fn render(t: &impl Template) -> Result {
    Ok(Html(t.render()?).into_response())
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    l: Layout,
    /// Shown in both languages: the user's locale is not always known here.
    other: Tr,
    message_id: &'static str,
}

fn error_message_id(status: StatusCode) -> &'static str {
    match status {
        StatusCode::FORBIDDEN => "error-forbidden",
        StatusCode::NOT_FOUND => "error-not-found",
        _ => "error-internal",
    }
}

/// A bilingual error page.
pub fn error_page(status: StatusCode) -> Response {
    error_page_tr(status, Tr::new(Locale::Id))
}

/// An error page in `tr`'s language first, then the other one.
pub fn error_page_tr(status: StatusCode, tr: Tr) -> Response {
    let other = Tr::new(match tr.locale {
        Locale::Id => Locale::En,
        Locale::En => Locale::Id,
    });
    let page = ErrorPage {
        l: Layout::public(tr, String::new()),
        other,
        message_id: error_message_id(status),
    };
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(_) => status.into_response(),
    }
}

pub async fn serve(
    database_url: &str,
    bind: SocketAddr,
    key_file: &Path,
    files_dir: &Path,
) -> anyhow::Result<()> {
    // Refuse to start without field keys (D-050), before touching the network.
    let keys = Arc::new(Keyring::load(key_file)?);
    let files = Files::local(files_dir)?;
    let pool = db::app_pool_lazy(database_url)?;
    if let Err(err) = db::ping(&pool).await {
        tracing::warn!(error = %err, "database not reachable at start; /healthz reports 503 until it is");
    }
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    let background = crate::jobs::spawn(pool.clone(), files.clone());
    let app = router(AppState {
        db: pool,
        keys,
        files,
    });
    let served = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;
    // An interrupted job is claimed again when its lease runs out.
    for task in background {
        task.abort();
    }
    served?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = term => {},
    }
    tracing::info!("shutting down");
}
