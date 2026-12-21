//! Global search (M5c, D-099): one box that finds pages, patients, visits, documents,
//! invoices, users, catalogue items, drugs, templates, ICD codes and audit-log entries.
//!
//! Each source is a [`Group`]. Pages and patients are open to every signed-in user; the
//! other groups are Admin only, like the pages they link to. Clinical free text is not
//! searched. Identifiers (NIK, BPJS number, phone) match only on the full value, through
//! the patient search's blind indexes (D-050).

use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::audit::{self, ACTIONS, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, Role};
use crate::billing::InvoiceStatus;
use crate::crypto::Keyring;
use crate::documents::{DocStatus, DocType};
use crate::i18n::{Locale, Tr};
use crate::icd;
use crate::patients::identity::Pronoun;
use crate::patients::search as patient_search;
use crate::refdata::CodeSet;
use crate::visits::VisitStatus;

/// Shorter queries are not searched.
pub const MIN_CHARS: usize = 2;
/// Longer queries are cut to this many characters.
pub const MAX_CHARS: usize = 100;

/// A source of results, in the order the result page lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Pages,
    Patients,
    Visits,
    Documents,
    Invoices,
    Users,
    Catalogue,
    Drugs,
    Templates,
    Icd10,
    Icd9cm,
    Audit,
}

impl Group {
    pub const ALL: [Group; 12] = [
        Group::Pages,
        Group::Patients,
        Group::Visits,
        Group::Documents,
        Group::Invoices,
        Group::Users,
        Group::Catalogue,
        Group::Drugs,
        Group::Templates,
        Group::Icd10,
        Group::Icd9cm,
        Group::Audit,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Group::Pages => "pages",
            Group::Patients => "patients",
            Group::Visits => "visits",
            Group::Documents => "documents",
            Group::Invoices => "invoices",
            Group::Users => "users",
            Group::Catalogue => "catalogue",
            Group::Drugs => "drugs",
            Group::Templates => "templates",
            Group::Icd10 => "icd10",
            Group::Icd9cm => "icd9cm",
            Group::Audit => "audit",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.code() == s)
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Group::Pages => "gs-group-pages",
            Group::Patients => "gs-group-patients",
            Group::Visits => "gs-group-visits",
            Group::Documents => "gs-group-documents",
            Group::Invoices => "gs-group-invoices",
            Group::Users => "gs-group-users",
            Group::Catalogue => "gs-group-catalogue",
            Group::Drugs => "gs-group-drugs",
            Group::Templates => "gs-group-templates",
            Group::Icd10 => "gs-group-icd10",
            Group::Icd9cm => "gs-group-icd9cm",
            Group::Audit => "gs-group-audit",
        }
    }

    /// Whether a user with this role may search the group.
    pub fn allowed(self, role: Role) -> bool {
        matches!(self, Group::Pages | Group::Patients) || role == Role::Admin
    }

    /// The groups a role may search, in display order.
    pub fn for_role(role: Role) -> Vec<Group> {
        Self::ALL.into_iter().filter(|g| g.allowed(role)).collect()
    }
}

/// A parsed query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Trimmed, inner whitespace collapsed, at most [`MAX_CHARS`] characters.
    pub text: String,
    pub lower: String,
    /// `ILIKE` pattern: `%text%`, escaped.
    pub like: String,
    /// The query as a whole number (visit number).
    pub number: Option<i64>,
    /// A document number typed short (`rx/2026/12`), written out (`RX/2026/00012`).
    pub doc_number: Option<String>,
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// `PREFIX/YYYY/N` with any spacing and case, as stored: `PREFIX/YYYY/NNNNN`.
fn doc_number(text: &str) -> Option<String> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let mut parts = compact.split('/');
    let (prefix, year, seq) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some()
        || prefix.is_empty()
        || !prefix.bytes().all(|b| b.is_ascii_alphabetic())
        || year.len() != 4
        || !year.bytes().all(|b| b.is_ascii_digit())
        || seq.is_empty()
        || seq.len() > 5
        || !seq.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let seq: u32 = seq.parse().ok()?;
    Some(format!("{}/{year}/{seq:05}", prefix.to_ascii_uppercase()))
}

impl Query {
    /// `None` when the query is shorter than [`MIN_CHARS`].
    pub fn parse(q: &str) -> Option<Self> {
        let text: String = q
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(MAX_CHARS)
            .collect();
        if text.chars().count() < MIN_CHARS {
            return None;
        }
        let lower = text.to_lowercase();
        let digits = text.trim_start_matches('#');
        let number = (!digits.is_empty()
            && digits.len() <= 12
            && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<i64>().ok())
        .flatten();
        Some(Self {
            like: format!("%{}%", like_escape(&text)),
            doc_number: doc_number(&text),
            number,
            lower,
            text,
        })
    }

    /// What the query was read as, for the audit log (field names, never values).
    pub fn kinds(&self) -> Vec<String> {
        let p = patient_search::plan(&self.text);
        let mut k = vec![];
        if p.patient_no_exact.is_some() {
            k.push("patient_no");
        }
        if p.nik {
            k.push("nik");
        }
        if p.bpjs {
            k.push("bpjs_no");
        }
        if p.phone.is_some() {
            k.push("phone");
        }
        if p.dob_from.is_some() {
            k.push("dob");
        }
        if self.doc_number.is_some() {
            k.push("document_no");
        }
        if p.name.is_some() {
            k.push("text");
        } else if k.is_empty() {
            k.push("number");
        }
        k.into_iter().map(str::to_owned).collect()
    }
}

/// One result line.
#[derive(Debug, Clone)]
pub struct Item {
    pub href: String,
    pub title: String,
    pub detail: String,
    /// Translated short labels (status, role, "inactive").
    pub badges: Vec<String>,
    /// The patient whose name the line shows, for the audit log.
    pub patient_id: Option<i64>,
}

/// One page of a group's results.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub items: Vec<Item>,
    /// Another page follows.
    pub more: bool,
}

impl Found {
    fn from(mut items: Vec<Item>, limit: usize) -> Self {
        let more = items.len() > limit;
        items.truncate(limit);
        Self { items, more }
    }
}

// --- Pages (features) -------------------------------------------------------------------

/// A page that search can lead to.
pub struct PageDef {
    pub href: &'static str,
    pub title_id: &'static str,
    /// Space-separated extra words people may type for the page.
    pub keywords_id: &'static str,
    pub admin: bool,
}

const fn page(
    href: &'static str,
    title_id: &'static str,
    keywords_id: &'static str,
    admin: bool,
) -> PageDef {
    PageDef {
        href,
        title_id,
        keywords_id,
        admin,
    }
}

/// Every page reachable from search. A page here must be a `GET` route with the same
/// access (tested in `tests/search.rs`).
pub const PAGES: &[PageDef] = &[
    page("/", "nav-home", "gs-kw-home", false),
    page("/queue", "queue-title", "gs-kw-queue", false),
    page("/patients", "pt-search-title", "gs-kw-patients", false),
    page("/patients/new", "pt-new-title", "gs-kw-patient-new", false),
    page("/account", "account-title", "gs-kw-account", false),
    page(
        "/account/password",
        "password-title",
        "gs-kw-password",
        false,
    ),
    page("/privacy", "privacy-title", "gs-kw-privacy", false),
    page("/corrections", "corr-title", "gs-kw-corrections", true),
    page("/users", "users-title", "gs-kw-users", true),
    page("/users/new", "users-new", "gs-kw-user-new", true),
    page("/operations", "ops-title", "gs-kw-operations", true),
    page("/audit", "audit-title", "gs-kw-audit", true),
    page("/settings", "settings-title", "gs-kw-settings", true),
    page("/settings/catalogue", "cat-title", "gs-kw-catalogue", true),
    page("/settings/drugs", "drug-title", "gs-kw-drugs", true),
    page("/settings/templates", "tpl-title", "gs-kw-templates", true),
    page("/settings/codes", "codes-title", "gs-kw-codes", true),
];

/// Pages whose title or keywords, in either language, contain every word of the query.
/// Best first: title starts with the query, title contains it, then keyword matches.
pub fn pages(tr: &Tr, role: Role, q: &Query) -> Vec<Item> {
    let other = Tr::new(match tr.locale {
        Locale::Id => Locale::En,
        Locale::En => Locale::Id,
    });
    let words: Vec<&str> = q.lower.split(' ').collect();
    let mut hits: Vec<(u8, usize, Item)> = PAGES
        .iter()
        .enumerate()
        .filter(|(_, p)| !p.admin || role == Role::Admin)
        .filter_map(|(i, p)| {
            let title = tr.t(p.title_id);
            let hay = [
                title.as_str(),
                &tr.t(p.keywords_id),
                &other.t(p.title_id),
                &other.t(p.keywords_id),
            ]
            .join(" ")
            .to_lowercase();
            if !words.iter().all(|w| hay.contains(w)) {
                return None;
            }
            let t = title.to_lowercase();
            let rank = if t.starts_with(&q.lower) {
                0
            } else if t.contains(&q.lower) {
                1
            } else {
                2
            };
            Some((
                rank,
                i,
                Item {
                    href: p.href.to_owned(),
                    title,
                    detail: String::new(),
                    badges: vec![],
                    patient_id: None,
                },
            ))
        })
        .collect();
    hits.sort_by_key(|(rank, i, _)| (*rank, *i));
    hits.into_iter().map(|(_, _, item)| item).collect()
}

// --- Database groups ----------------------------------------------------------------------

fn person(pronoun: Option<Pronoun>, name: String) -> String {
    match pronoun {
        Some(p) => format!("{} {name}", p.code()),
        None => name,
    }
}

fn day_text(at: OffsetDateTime) -> String {
    let d = at.to_offset(crate::jobs::WIB).date();
    format!("{:02}-{:02}-{}", d.day(), u8::from(d.month()), d.year())
}

fn time_text(at: OffsetDateTime) -> String {
    let t = at.to_offset(crate::jobs::WIB);
    format!("{} {:02}:{:02}", day_text(at), t.hour(), t.minute())
}

fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn snippet(text: &str) -> String {
    const MAX: usize = 120;
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() <= MAX {
        one_line
    } else {
        let cut: String = one_line.chars().take(MAX).collect();
        format!("{}…", cut.trim_end())
    }
}

/// Which lines of a group to return: `limit` after skipping `offset`.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub limit: usize,
    pub offset: usize,
}

/// Runs one group: the lines in `w`, and whether more follow. The caller checks
/// [`Group::allowed`].
pub async fn group(
    conn: &mut PgConnection,
    keys: &Keyring,
    tr: &Tr,
    role: Role,
    g: Group,
    q: &Query,
    w: Window,
) -> anyhow::Result<Found> {
    let Window { limit, offset } = w;
    let lim = i64::try_from(limit + 1)?;
    let off = i64::try_from(offset)?;
    let items = match g {
        Group::Pages => pages(tr, role, q)
            .into_iter()
            .skip(offset)
            .take(limit + 1)
            .collect(),
        Group::Patients => patients(conn, keys, tr, q, lim, off).await?,
        Group::Visits => visits(conn, tr, q, lim, off).await?,
        Group::Documents => documents(conn, tr, q, lim, off).await?,
        Group::Invoices => invoices(conn, tr, q, lim, off).await?,
        Group::Users => users(conn, tr, q, lim, off).await?,
        Group::Catalogue => catalogue(conn, tr, q, lim, off).await?,
        Group::Drugs => drugs(conn, tr, q, lim, off).await?,
        Group::Templates => templates(conn, tr, q, lim, off).await?,
        Group::Icd10 => codes(conn, tr, CodeSet::Icd10, q, limit + 1, offset).await?,
        Group::Icd9cm => codes(conn, tr, CodeSet::Icd9cm, q, limit + 1, offset).await?,
        Group::Audit => audit_log(conn, tr, q, lim, off).await?,
    };
    Ok(Found::from(items, limit))
}

async fn patients(
    conn: &mut PgConnection,
    keys: &Keyring,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let hits = patient_search::search_page(conn, keys, &q.text, false, limit, offset).await?;
    Ok(hits
        .into_iter()
        .map(|h| {
            let mut badges = vec![];
            if let Some(i) = h.insurance {
                badges.push(tr.t(i.message_id()));
            }
            if h.needs_completion {
                badges.push(tr.t("pt-needs-completion"));
            }
            let dob = h
                .dob
                .map(|d| format!("{:02}-{:02}-{}", d.day(), u8::from(d.month()), d.year()))
                .unwrap_or_default();
            Item {
                href: format!("/patients/{}", h.id),
                title: person(h.pronoun, h.full_name),
                detail: join(&[&h.patient_no, &dob]),
                badges,
                patient_id: Some(h.id),
            }
        })
        .collect())
}

async fn visits(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let Some(no) = q.number else {
        return Ok(vec![]);
    };
    let rows = sqlx::query!(
        r#"SELECT v.id, v.visit_no, v.visit_at, v.patient_id, p.patient_no, pv.full_name,
                  pv.pronoun AS "pronoun: Pronoun", r.status AS "status?: VisitStatus"
           FROM visit v
           JOIN patient p ON p.id = v.patient_id
           JOIN patient_version pv ON pv.id = p.current_version_id
           LEFT JOIN visit_revision r ON r.id = v.current_revision_id
           WHERE v.visit_no = $1
           ORDER BY v.id DESC
           LIMIT $2 OFFSET $3"#,
        no,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Item {
            href: format!("/visits/{}", r.id),
            title: tr.t1("gs-visit-title", "no", &r.visit_no.to_string()),
            detail: join(&[
                &r.patient_no,
                &person(r.pronoun, r.full_name),
                &day_text(r.visit_at),
            ]),
            badges: r.status.map(|s| tr.t(s.message_id())).into_iter().collect(),
            patient_id: Some(r.patient_id),
        })
        .collect())
}

async fn documents(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT d.id, d.type AS "doc_type: DocType", d.number AS "number!", d.issued_at,
                  d.status AS "status: DocStatus", d.replaced_at IS NOT NULL AS "replaced!",
                  d.patient_id, p.patient_no, pv.full_name, pv.pronoun AS "pronoun: Pronoun"
           FROM document d
           JOIN patient p ON p.id = d.patient_id
           JOIN patient_version pv ON pv.id = p.current_version_id
           WHERE d.number IS NOT NULL AND (d.number = $1 OR d.number ILIKE $2)
           ORDER BY (d.number = $1) DESC, d.issued_at DESC, d.id DESC
           LIMIT $3 OFFSET $4"#,
        q.doc_number.as_deref().unwrap_or(""),
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let status = if r.replaced {
                "doc-status-replaced"
            } else {
                match r.status {
                    DocStatus::Issued => "doc-status-issued",
                    DocStatus::Void => "doc-status-void",
                }
            };
            Item {
                href: format!("/documents/{}/pdf", r.id),
                title: format!("{} {}", tr.t(r.doc_type.message_id()), r.number),
                detail: join(&[
                    &r.patient_no,
                    &person(r.pronoun, r.full_name),
                    &day_text(r.issued_at),
                ]),
                badges: vec![tr.t(status)],
                patient_id: Some(r.patient_id),
            }
        })
        .collect())
}

async fn invoices(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT i.id, i.number AS "number!", i.status AS "status: InvoiceStatus", i.total,
                  i.issued_at, i.visit_id, i.patient_id, p.patient_no, pv.full_name,
                  pv.pronoun AS "pronoun: Pronoun"
           FROM invoice i
           JOIN patient p ON p.id = i.patient_id
           JOIN patient_version pv ON pv.id = p.current_version_id
           WHERE i.number IS NOT NULL AND (i.number = $1 OR i.number ILIKE $2)
           ORDER BY (i.number = $1) DESC, i.issued_at DESC NULLS LAST, i.id DESC
           LIMIT $3 OFFSET $4"#,
        q.doc_number.as_deref().unwrap_or(""),
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Item {
            href: match r.visit_id {
                Some(v) => format!("/visits/{v}/fee"),
                None => format!("/patients/{}/billing", r.patient_id),
            },
            title: r.number,
            detail: join(&[
                &r.patient_no,
                &person(r.pronoun, r.full_name),
                &crate::money::format(r.total, tr.locale),
                &r.issued_at.map(day_text).unwrap_or_default(),
            ]),
            badges: vec![tr.t(r.status.message_id())],
            patient_id: Some(r.patient_id),
        })
        .collect())
}

async fn users(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT id, username, display_name, role AS "role: Role", is_active
           FROM app_user
           WHERE username ILIKE $1 OR display_name ILIKE $1
           ORDER BY is_active DESC, display_name, id
           LIMIT $2 OFFSET $3"#,
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut badges = vec![tr.t(match r.role {
                Role::Admin => "role-admin",
                Role::Assistant => "role-assistant",
            })];
            if !r.is_active {
                badges.push(tr.t("gs-inactive"));
            }
            Item {
                href: "/users".to_owned(),
                title: r.display_name,
                detail: r.username,
                badges,
                patient_id: None,
            }
        })
        .collect())
}

async fn catalogue(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT id, name, category, default_icd9cm_code, is_active
           FROM price_item
           WHERE name ILIKE $1 OR category ILIKE $1 OR default_icd9cm_code ILIKE $1
           ORDER BY is_active DESC, name, id
           LIMIT $2 OFFSET $3"#,
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Item {
            href: format!("/settings/catalogue/{}", r.id),
            title: r.name,
            detail: join(&[
                r.category.as_deref().unwrap_or(""),
                r.default_icd9cm_code.as_deref().unwrap_or(""),
            ]),
            badges: if r.is_active {
                vec![]
            } else {
                vec![tr.t("gs-inactive")]
            },
            patient_id: None,
        })
        .collect())
}

async fn drugs(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT id, name, strength, default_signa, is_active
           FROM drug
           WHERE name ILIKE $1 OR (name || ' ' || strength) ILIKE $1 OR kfa_code ILIKE $1
           ORDER BY is_active DESC, name, strength, id
           LIMIT $2 OFFSET $3"#,
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Item {
            href: format!("/settings/drugs/{}", r.id),
            title: join(&[&r.name, &r.strength]).replace(" · ", " "),
            detail: r.default_signa.unwrap_or_default(),
            badges: if r.is_active {
                vec![]
            } else {
                vec![tr.t("gs-inactive")]
            },
            patient_id: None,
        })
        .collect())
}

async fn templates(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let rows = sqlx::query!(
        r#"SELECT id, title, body_id, body_en, is_active
           FROM text_template
           WHERE title ILIKE $1 OR body_id ILIKE $1 OR body_en ILIKE $1
           ORDER BY is_active DESC, title, id
           LIMIT $2 OFFSET $3"#,
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let body = match (tr.locale, &r.body_en) {
                (Locale::En, Some(en)) => en.as_str(),
                _ => r.body_id.as_str(),
            };
            Item {
                href: format!("/settings/templates/{}", r.id),
                title: r.title.clone(),
                detail: snippet(body),
                badges: if r.is_active {
                    vec![]
                } else {
                    vec![tr.t("gs-inactive")]
                },
                patient_id: None,
            }
        })
        .collect())
}

async fn codes(
    conn: &mut PgConnection,
    tr: &Tr,
    set: CodeSet,
    q: &Query,
    limit: usize,
    offset: usize,
) -> anyhow::Result<Vec<Item>> {
    let rows = icd::search(conn, set, &q.text, false).await?;
    Ok(rows
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|c| {
            let mut s = form_urlencoded::Serializer::new(String::new());
            s.append_pair("set", set.name()).append_pair("q", &c.code);
            Item {
                href: format!("/settings/codes?{}", s.finish()),
                title: format!("{} {}", c.code, c.label(tr.locale)),
                detail: if tr.locale == Locale::Id && c.label_id.is_some() {
                    c.title_en.clone()
                } else {
                    String::new()
                },
                badges: if c.is_dental_shortlist {
                    vec![tr.t("gs-shortlist")]
                } else {
                    vec![]
                },
                patient_id: None,
            }
        })
        .collect())
}

/// Actions whose label (either language) or code contains the query.
fn matching_actions(q: &Query) -> Vec<String> {
    let id = Tr::new(Locale::Id);
    let en = Tr::new(Locale::En);
    ACTIONS
        .iter()
        .filter(|(code, label)| {
            code.replace('_', " ").contains(&q.lower)
                || id.t(label).to_lowercase().contains(&q.lower)
                || en.t(label).to_lowercase().contains(&q.lower)
        })
        .map(|(code, _)| (*code).to_owned())
        .collect()
}

async fn audit_log(
    conn: &mut PgConnection,
    tr: &Tr,
    q: &Query,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<Item>> {
    let actions = matching_actions(q);
    // Users and the patient are matched first, on their own small tables, so the log
    // itself is scanned without joins (newest first); only the shown rows are joined.
    let user_ids: Vec<i64> = sqlx::query_scalar!(
        "SELECT id FROM app_user WHERE username ILIKE $1 OR display_name ILIKE $1",
        q.like
    )
    .fetch_all(&mut *conn)
    .await?;
    let patient_id = match patient_search::plan(&q.text).patient_no_exact {
        Some(no) => {
            sqlx::query_scalar!("SELECT id FROM patient WHERE patient_no = $1", no)
                .fetch_optional(&mut *conn)
                .await?
        }
        None => None,
    };
    let rows = sqlx::query!(
        r#"WITH hit AS (
             SELECT id FROM audit_log
             WHERE action = ANY($1::text[]::audit_action[])
                OR user_id = ANY($2)
                OR patient_id = $3
                OR entity_type ILIKE $4 OR reason ILIKE $4
             ORDER BY id DESC
             LIMIT $5 OFFSET $6)
           SELECT a.id, a.at, a.action::text AS "action!", u.display_name AS "user_name?",
                  a.entity_type, a.entity_id, p.patient_no AS "patient_no?", a.reason
           FROM hit JOIN audit_log a ON a.id = hit.id
           LEFT JOIN app_user u ON u.id = a.user_id
           LEFT JOIN patient p ON p.id = a.patient_id
           ORDER BY a.id DESC"#,
        &actions,
        &user_ids,
        patient_id,
        q.like,
        limit,
        offset
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let action = ACTIONS
                .iter()
                .find(|(c, _)| *c == r.action)
                .map_or("audit-action-unknown", |(_, id)| id);
            let entity = match (r.entity_type, r.entity_id) {
                (Some(t), Some(i)) => format!("{t} {i}"),
                (Some(t), None) => t,
                _ => String::new(),
            };
            Item {
                // The newest row on that page of the log is this one.
                href: format!("/audit?before={}", r.id + 1),
                title: join(&[
                    &tr.t(action),
                    &r.user_name.unwrap_or_else(|| tr.t("audit-system")),
                ]),
                detail: join(&[
                    &time_text(r.at),
                    &entity,
                    r.patient_no.as_deref().unwrap_or(""),
                    r.reason.as_deref().unwrap_or(""),
                ]),
                badges: vec![],
                patient_id: None,
            }
        })
        .collect())
}

// --- Audit ----------------------------------------------------------------------------------

/// Records a search: one `search` row naming what the query was read as and how many
/// lines were shown (never the query text, D-099), plus one row per patient whose name
/// was shown, so "who saw this patient" includes search results.
pub async fn record(
    conn: &mut PgConnection,
    user_id: i64,
    client: &ClientInfo,
    q: &Query,
    scope: &str,
    shown: &[&Item],
) -> anyhow::Result<()> {
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let mut e = client.stamp(AuditEntry::new(AuditAction::Search).entity("search", None));
    e.user_id = Some(user_id);
    e.changed_fields = Some(q.kinds());
    e.reason = Some(format!("scope={scope}; results={}", shown.len()));
    audit::record(&mut tx, &e).await?;
    let mut seen = std::collections::BTreeSet::new();
    for pid in shown.iter().filter_map(|i| i.patient_id) {
        if seen.insert(pid) {
            let mut e =
                client.stamp(AuditEntry::new(AuditAction::Search).entity("patient", Some(pid)));
            e.user_id = Some(user_id);
            e.patient_id = Some(pid);
            audit::record(&mut tx, &e).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn queries() {
        assert_eq!(Query::parse(" a "), None);
        let q = Query::parse("  Siti   Aminah ").unwrap();
        assert_eq!(q.text, "Siti Aminah");
        assert_eq!(q.lower, "siti aminah");
        assert_eq!(q.like, "%Siti Aminah%");
        assert_eq!(q.number, None);
        assert_eq!(Query::parse("50%_x").unwrap().like, "%50\\%\\_x%");
        assert_eq!(Query::parse("#30001").unwrap().number, Some(30001));
        assert_eq!(
            Query::parse("x".repeat(300).as_str()).unwrap().text.len(),
            MAX_CHARS
        );
    }

    #[test]
    fn document_numbers() {
        assert_eq!(doc_number("rx/2026/12").as_deref(), Some("RX/2026/00012"));
        assert_eq!(
            doc_number("NOTA / 2026 / 00007").as_deref(),
            Some("NOTA/2026/00007")
        );
        assert_eq!(doc_number("RX/26/12"), None);
        assert_eq!(doc_number("RX/2026/123456"), None);
        assert_eq!(doc_number("12/2026/1"), None);
        assert_eq!(doc_number("siti"), None);
    }

    #[test]
    fn kinds_name_fields_not_values() {
        assert_eq!(Query::parse("siti").unwrap().kinds(), ["text"]);
        assert_eq!(Query::parse("P_12").unwrap().kinds(), ["patient_no"]);
        assert_eq!(
            Query::parse("3201234567890001").unwrap().kinds(),
            ["nik"],
            "a NIK is never written to the log, only that one was searched"
        );
        // Also searched as text (patient names), and logged as such.
        assert_eq!(
            Query::parse("rx/2026/1").unwrap().kinds(),
            ["document_no", "text"]
        );
    }

    #[test]
    fn page_search_both_languages_and_roles() {
        let id = Tr::new(Locale::Id);
        let q = |s: &str| Query::parse(s).unwrap();
        let hrefs = |items: Vec<Item>| items.into_iter().map(|i| i.href).collect::<Vec<_>>();
        // Indonesian UI, English word.
        assert!(
            hrefs(pages(&id, Role::Admin, &q("password")))
                .contains(&"/account/password".to_owned())
        );
        assert!(
            hrefs(pages(&id, Role::Admin, &q("kata sandi")))
                .contains(&"/account/password".to_owned())
        );
        // Admin pages are hidden from Assistants.
        assert!(
            hrefs(pages(&id, Role::Admin, &q("katalog")))
                .contains(&"/settings/catalogue".to_owned())
        );
        assert!(pages(&id, Role::Assistant, &q("katalog")).is_empty());
        // Title prefix ranks first.
        assert_eq!(pages(&id, Role::Admin, &q("antrean"))[0].href, "/queue");
    }

    #[test]
    fn actions_match_labels() {
        let a = matching_actions(&Query::parse("cetak").unwrap());
        assert_eq!(a, ["print"]);
        let a = matching_actions(&Query::parse("login").unwrap());
        assert!(a.contains(&"login".to_owned()) && a.contains(&"login_failed".to_owned()));
    }
}
