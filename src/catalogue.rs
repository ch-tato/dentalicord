//! Admin-maintained reference data (SET-02): the procedure catalogue with optional
//! suggested prices (BIL-01, D-025), the drug list (D-022) and the aftercare and tips
//! templates (D-021, D-062). Nothing is deleted; items are deactivated (D-084).

use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::visits::prescription::DosageForm;

pub type Errors = Vec<(&'static str, &'static str)>;

fn audit_entry(
    actor: &User,
    client: &ClientInfo,
    action: AuditAction,
    entity: &str,
    id: i64,
    fields: Vec<String>,
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity(entity, Some(id));
    e.user_id = Some(actor.id);
    e.changed_fields = Some(fields);
    e
}

fn opt(s: &str) -> Option<String> {
    Some(s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn length(errors: &mut Errors, field: &'static str, v: &str, min: usize, max: usize) {
    let n = v.trim().chars().count();
    if n < min {
        errors.push((field, "set-error-required"));
    } else if n > max {
        errors.push((field, "visit-error-too-long"));
    }
}

fn changed(pairs: &[(&str, bool)]) -> Vec<String> {
    pairs
        .iter()
        .filter(|(_, c)| *c)
        .map(|(n, _)| (*n).to_owned())
        .collect()
}

// --- Procedure catalogue -----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceItem {
    pub id: i64,
    pub name: String,
    pub category: Option<String>,
    pub default_code: Option<String>,
    pub requires_consent: bool,
    pub bpjs_covered: bool,
    pub is_active: bool,
    /// The suggestion valid today, if any.
    pub suggested_price: Option<i64>,
}

pub async fn price_items(
    conn: &mut PgConnection,
    active_only: bool,
    today: Date,
) -> anyhow::Result<Vec<PriceItem>> {
    Ok(sqlx::query_as!(
        PriceItem,
        r#"SELECT i.id, i.name, i.category, i.default_icd9cm_code AS default_code,
                  i.requires_written_consent AS requires_consent, i.bpjs_covered, i.is_active,
                  (SELECT p.suggested_price FROM price_item_price p
                   WHERE p.price_item_id = i.id AND p.valid_from <= $2
                   ORDER BY p.valid_from DESC, p.id DESC LIMIT 1) AS suggested_price
           FROM price_item i
           WHERE (NOT $1 OR i.is_active)
           ORDER BY i.is_active DESC, coalesce(i.category, ''), lower(i.name)"#,
        active_only,
        today
    )
    .fetch_all(conn)
    .await?)
}

pub async fn price_item(
    conn: &mut PgConnection,
    id: i64,
    today: Date,
) -> anyhow::Result<Option<PriceItem>> {
    Ok(price_items(conn, false, today)
        .await?
        .into_iter()
        .find(|i| i.id == id))
}

/// The suggested price valid on `date` (D-025: a suggestion only).
pub async fn suggested_price_on(
    conn: &mut PgConnection,
    item: i64,
    date: Date,
) -> anyhow::Result<Option<i64>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT suggested_price FROM price_item_price
           WHERE price_item_id = $1 AND valid_from <= $2
           ORDER BY valid_from DESC, id DESC LIMIT 1"#,
        item,
        date
    )
    .fetch_optional(conn)
    .await?
    .flatten())
}

pub struct PriceRow {
    pub valid_from: Date,
    pub price: Option<i64>,
    pub created_at: OffsetDateTime,
}

pub async fn price_history(conn: &mut PgConnection, item: i64) -> anyhow::Result<Vec<PriceRow>> {
    Ok(sqlx::query_as!(
        PriceRow,
        r#"SELECT valid_from, suggested_price AS price, created_at FROM price_item_price
           WHERE price_item_id = $1 ORDER BY valid_from DESC, id DESC"#,
        item
    )
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, Default)]
pub struct PriceItemForm {
    pub name: String,
    pub category: String,
    pub default_code: String,
    pub requires_consent: bool,
    pub bpjs_covered: bool,
    pub is_active: bool,
    /// Typed text of the suggested price; empty = no suggestion.
    pub suggested_price: String,
}

/// Creates (`id` = None) or updates a catalogue item. A changed suggestion adds a price
/// row valid from `today`; existing invoices keep their prices (criterion M4-7).
pub async fn save_price_item(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    id: Option<i64>,
    f: &PriceItemForm,
    today: Date,
) -> anyhow::Result<Result<i64, Errors>> {
    let mut errors = vec![];
    length(&mut errors, "name", &f.name, 1, 200);
    length(&mut errors, "category", &f.category, 0, 100);
    let price = match f.suggested_price.trim() {
        "" => None,
        t => match crate::money::parse(t) {
            Some(p) => Some(p),
            None => {
                errors.push(("suggested_price", "money-error-amount"));
                None
            }
        },
    };
    let code = opt(&f.default_code);
    if let Some(c) = &code {
        let ok = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT FROM icd9cm_code WHERE code = $1) AS "e!""#,
            c
        )
        .fetch_one(&mut *conn)
        .await?;
        if !ok {
            errors.push(("default_code", "proc-error-code"));
        }
    }
    let name = f.name.trim();
    let clash = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM price_item WHERE lower(name) = lower($1)
                          AND id IS DISTINCT FROM $2) AS "e!""#,
        name,
        id
    )
    .fetch_one(&mut *conn)
    .await?;
    if clash {
        errors.push(("name", "set-error-duplicate"));
    }
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    let category = opt(&f.category);
    let (id, fields, action) = match id {
        None => {
            let id = sqlx::query_scalar!(
                r#"INSERT INTO price_item (name, category, default_icd9cm_code,
                                           requires_written_consent, bpjs_covered, is_active,
                                           created_by, updated_by)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $7) RETURNING id"#,
                name,
                category,
                code,
                f.requires_consent,
                f.bpjs_covered,
                f.is_active,
                actor.id
            )
            .fetch_one(&mut *conn)
            .await?;
            let mut fields = vec!["price_item".to_owned()];
            if price.is_some() {
                sqlx::query!(
                    r#"INSERT INTO price_item_price (price_item_id, suggested_price, valid_from,
                                                     created_by)
                       VALUES ($1, $2, $3, $4)"#,
                    id,
                    price,
                    today,
                    actor.id
                )
                .execute(&mut *conn)
                .await?;
                fields.push("suggested_price".to_owned());
            }
            (id, fields, AuditAction::Create)
        }
        Some(id) => {
            let Some(old) = price_item(conn, id, today).await? else {
                return Ok(Err(vec![("name", "error-not-found")]));
            };
            let fields = changed(&[
                ("name", old.name != name),
                ("category", old.category != category),
                ("default_icd9cm_code", old.default_code != code),
                (
                    "requires_written_consent",
                    old.requires_consent != f.requires_consent,
                ),
                ("bpjs_covered", old.bpjs_covered != f.bpjs_covered),
                ("is_active", old.is_active != f.is_active),
                ("suggested_price", old.suggested_price != price),
            ]);
            if fields.is_empty() {
                return Ok(Ok(id));
            }
            sqlx::query!(
                r#"UPDATE price_item SET name = $2, category = $3, default_icd9cm_code = $4,
                       requires_written_consent = $5, bpjs_covered = $6, is_active = $7,
                       updated_at = now(), updated_by = $8
                   WHERE id = $1"#,
                id,
                name,
                category,
                code,
                f.requires_consent,
                f.bpjs_covered,
                f.is_active,
                actor.id
            )
            .execute(&mut *conn)
            .await?;
            if old.suggested_price != price {
                sqlx::query!(
                    r#"INSERT INTO price_item_price (price_item_id, suggested_price, valid_from,
                                                     created_by)
                       VALUES ($1, $2, $3, $4)"#,
                    id,
                    price,
                    today,
                    actor.id
                )
                .execute(&mut *conn)
                .await?;
            }
            (id, fields, AuditAction::Update)
        }
    };
    audit::record(
        conn,
        &audit_entry(actor, client, action, "price_item", id, fields),
    )
    .await?;
    Ok(Ok(id))
}

// --- Drug list ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drug {
    pub id: i64,
    pub name: String,
    pub strength: String,
    pub dosage_form: DosageForm,
    pub default_signa: Option<String>,
    pub default_quantity: Option<i32>,
    pub kfa_code: Option<String>,
    pub is_active: bool,
}

pub async fn drugs(conn: &mut PgConnection, active_only: bool) -> anyhow::Result<Vec<Drug>> {
    Ok(sqlx::query_as!(
        Drug,
        r#"SELECT id, name, strength, dosage_form AS "dosage_form: DosageForm", default_signa,
                  default_quantity, kfa_code, is_active
           FROM drug WHERE (NOT $1 OR is_active)
           ORDER BY is_active DESC, lower(name), strength"#,
        active_only
    )
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, Default)]
pub struct DrugForm {
    pub name: String,
    pub strength: String,
    pub dosage_form: String,
    pub default_signa: String,
    pub default_quantity: String,
    pub kfa_code: String,
    pub is_active: bool,
}

pub async fn save_drug(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    id: Option<i64>,
    f: &DrugForm,
) -> anyhow::Result<Result<i64, Errors>> {
    let mut errors = vec![];
    length(&mut errors, "name", &f.name, 1, 200);
    length(&mut errors, "strength", &f.strength, 0, 100);
    length(&mut errors, "default_signa", &f.default_signa, 0, 200);
    length(&mut errors, "kfa_code", &f.kfa_code, 0, 50);
    let form = DosageForm::parse(f.dosage_form.trim());
    if form.is_none() {
        errors.push(("dosage_form", "rx-error-form"));
    }
    let qty = match f.default_quantity.trim() {
        "" => None,
        t => match t.parse::<i32>().ok().filter(|q| (1..=999).contains(q)) {
            Some(q) => Some(q),
            None => {
                errors.push(("default_quantity", "rx-error-quantity"));
                None
            }
        },
    };
    let (name, strength) = (f.name.trim(), f.strength.trim());
    if let Some(form) = form {
        let clash = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT FROM drug WHERE lower(name) = lower($1)
                              AND lower(strength) = lower($2) AND dosage_form = $3
                              AND id IS DISTINCT FROM $4) AS "e!""#,
            name,
            strength,
            form as DosageForm,
            id
        )
        .fetch_one(&mut *conn)
        .await?;
        if clash {
            errors.push(("name", "set-error-duplicate"));
        }
    }
    let Some(form) = form.filter(|_| errors.is_empty()) else {
        return Ok(Err(errors));
    };
    let (signa, kfa) = (opt(&f.default_signa), opt(&f.kfa_code));
    let (id, fields, action) = match id {
        None => {
            let id = sqlx::query_scalar!(
                r#"INSERT INTO drug (name, strength, dosage_form, default_signa,
                                     default_quantity, kfa_code, is_active, created_by,
                                     updated_by)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8) RETURNING id"#,
                name,
                strength,
                form as DosageForm,
                signa,
                qty,
                kfa,
                f.is_active,
                actor.id
            )
            .fetch_one(&mut *conn)
            .await?;
            (id, vec!["drug".to_owned()], AuditAction::Create)
        }
        Some(id) => {
            let Some(old) = drugs(conn, false).await?.into_iter().find(|d| d.id == id) else {
                return Ok(Err(vec![("name", "error-not-found")]));
            };
            let fields = changed(&[
                ("name", old.name != name),
                ("strength", old.strength != strength),
                ("dosage_form", old.dosage_form != form),
                ("default_signa", old.default_signa != signa),
                ("default_quantity", old.default_quantity != qty),
                ("kfa_code", old.kfa_code != kfa),
                ("is_active", old.is_active != f.is_active),
            ]);
            if fields.is_empty() {
                return Ok(Ok(id));
            }
            sqlx::query!(
                r#"UPDATE drug SET name = $2, strength = $3, dosage_form = $4,
                       default_signa = $5, default_quantity = $6, kfa_code = $7,
                       is_active = $8, updated_at = now(), updated_by = $9
                   WHERE id = $1"#,
                id,
                name,
                strength,
                form as DosageForm,
                signa,
                qty,
                kfa,
                f.is_active,
                actor.id
            )
            .execute(&mut *conn)
            .await?;
            (id, fields, AuditAction::Update)
        }
    };
    audit::record(
        conn,
        &audit_entry(actor, client, action, "drug", id, fields),
    )
    .await?;
    Ok(Ok(id))
}

// --- Aftercare and tips templates ------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "template_kind", rename_all = "snake_case")]
pub enum TemplateKind {
    Aftercare,
    Tips,
    ConsentInfo,
}

impl TemplateKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "aftercare" => Some(Self::Aftercare),
            "tips" => Some(Self::Tips),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Aftercare => "aftercare",
            Self::Tips => "tips",
            Self::ConsentInfo => "consent_info",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Self::Aftercare => "tpl-kind-aftercare",
            Self::Tips => "tpl-kind-tips",
            Self::ConsentInfo => "tpl-kind-consent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "template_topic", rename_all = "snake_case")]
pub enum TemplateTopic {
    Extraction,
    Filling,
    Scaling,
    Ortho,
    Prostho,
    Other,
}

impl TemplateTopic {
    pub const ALL: [TemplateTopic; 6] = [
        Self::Extraction,
        Self::Filling,
        Self::Scaling,
        Self::Ortho,
        Self::Prostho,
        Self::Other,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Extraction => "extraction",
            Self::Filling => "filling",
            Self::Scaling => "scaling",
            Self::Ortho => "ortho",
            Self::Prostho => "prostho",
            Self::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.code() == s)
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Self::Extraction => "tpl-topic-extraction",
            Self::Filling => "tpl-topic-filling",
            Self::Scaling => "tpl-topic-scaling",
            Self::Ortho => "tpl-topic-ortho",
            Self::Prostho => "tpl-topic-prostho",
            Self::Other => "tpl-topic-other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    pub id: i64,
    pub kind: TemplateKind,
    pub topic: TemplateTopic,
    pub title: String,
    pub body_id: String,
    pub body_en: Option<String>,
    pub is_active: bool,
}

pub async fn templates(
    conn: &mut PgConnection,
    kind: Option<TemplateKind>,
    active_only: bool,
) -> anyhow::Result<Vec<Template>> {
    Ok(sqlx::query_as!(
        Template,
        r#"SELECT id, kind AS "kind: TemplateKind", topic AS "topic: TemplateTopic", title,
                  body_id, body_en, is_active
           FROM text_template
           WHERE ($1::template_kind IS NULL OR kind = $1) AND (NOT $2 OR is_active)
           ORDER BY is_active DESC, kind, topic, lower(title)"#,
        kind as Option<TemplateKind>,
        active_only
    )
    .fetch_all(conn)
    .await?)
}

#[derive(Debug, Clone, Default)]
pub struct TemplateForm {
    pub kind: String,
    pub topic: String,
    pub title: String,
    pub body_id: String,
    pub body_en: String,
    pub is_active: bool,
}

pub async fn save_template(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    id: Option<i64>,
    f: &TemplateForm,
) -> anyhow::Result<Result<i64, Errors>> {
    let mut errors = vec![];
    let kind = TemplateKind::parse(f.kind.trim());
    if kind.is_none() {
        errors.push(("kind", "tpl-error-kind"));
    }
    let topic = TemplateTopic::parse(f.topic.trim());
    if topic.is_none() {
        errors.push(("topic", "tpl-error-topic"));
    }
    length(&mut errors, "title", &f.title, 1, 200);
    length(&mut errors, "body_id", &f.body_id, 1, 2000);
    length(&mut errors, "body_en", &f.body_en, 0, 2000);
    let (Some(kind), Some(topic)) = (kind, topic) else {
        return Ok(Err(errors));
    };
    if !errors.is_empty() {
        return Ok(Err(errors));
    }
    let (title, body_id, body_en) = (f.title.trim(), f.body_id.trim(), opt(&f.body_en));
    let (id, fields, action) = match id {
        None => {
            let id = sqlx::query_scalar!(
                r#"INSERT INTO text_template (kind, topic, title, body_id, body_en, is_active,
                                              created_by, updated_by)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $7) RETURNING id"#,
                kind as TemplateKind,
                topic as TemplateTopic,
                title,
                body_id,
                body_en,
                f.is_active,
                actor.id
            )
            .fetch_one(&mut *conn)
            .await?;
            (id, vec!["text_template".to_owned()], AuditAction::Create)
        }
        Some(id) => {
            let Some(old) = templates(conn, None, false)
                .await?
                .into_iter()
                .find(|t| t.id == id)
            else {
                return Ok(Err(vec![("title", "error-not-found")]));
            };
            let fields = changed(&[
                ("kind", old.kind != kind),
                ("topic", old.topic != topic),
                ("title", old.title != title),
                ("body_id", old.body_id != body_id),
                ("body_en", old.body_en != body_en),
                ("is_active", old.is_active != f.is_active),
            ]);
            if fields.is_empty() {
                return Ok(Ok(id));
            }
            sqlx::query!(
                r#"UPDATE text_template SET kind = $2, topic = $3, title = $4, body_id = $5,
                       body_en = $6, is_active = $7, updated_at = now(), updated_by = $8
                   WHERE id = $1"#,
                id,
                kind as TemplateKind,
                topic as TemplateTopic,
                title,
                body_id,
                body_en,
                f.is_active,
                actor.id
            )
            .execute(&mut *conn)
            .await?;
            (id, fields, AuditAction::Update)
        }
    };
    audit::record(
        conn,
        &audit_entry(actor, client, action, "text_template", id, fields),
    )
    .await?;
    Ok(Ok(id))
}
