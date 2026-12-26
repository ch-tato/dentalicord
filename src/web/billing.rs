//! Step 3.8 fee and the patient's billing page (MR-13, BIL-02–06; D-023–D-025, D-082,
//! D-084). Admin only (criterion M4-10).

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use serde::Deserialize;

use super::guard::{Ctx, see_other};
use super::patients::date_text;
use super::visits::{MsgQuery, Shell, error_text, not_found, shell};
use super::{AppState, Layout, Result, error_page_tr, render};
use crate::billing::{self, DiscountType, Invoice, InvoiceStatus, Method, Outcome};
use crate::catalogue::{self, TemplateKind};
use crate::i18n::Locale;
use crate::money;
use crate::patients::identity::today_wib;
use crate::visits;

pub struct LineRow {
    pub id: i64,
    pub line_no: i16,
    pub description: String,
    pub quantity: i16,
    /// Typed form of the price (no separators), for the edit field.
    pub unit_price_raw: String,
    pub unit_price: String,
    pub total: String,
    pub coverage: &'static str,
    pub coverage_id: &'static str,
}

pub struct AllocRow {
    pub id: i64,
    pub date: String,
    pub method_id: &'static str,
    pub amount: String,
    pub from_deposit: bool,
    pub void: bool,
}

/// An invoice as shown.
pub struct InvoiceView {
    pub id: i64,
    pub number: String,
    pub status_id: &'static str,
    pub is_draft: bool,
    pub payable: bool,
    pub lines: Vec<LineRow>,
    pub subtotal: String,
    pub discount_kind: &'static str,
    pub discount_value: String,
    pub discount: String,
    pub total: String,
    pub paid: String,
    pub due: String,
    pub due_raw: String,
    pub tips: String,
    pub allocations: Vec<AllocRow>,
}

fn rp(v: i64, locale: Locale) -> String {
    money::format(v, locale)
}

async fn invoice_view(
    conn: &mut sqlx::PgConnection,
    inv: &Invoice,
    locale: Locale,
) -> anyhow::Result<InvoiceView> {
    let lines = billing::lines(conn, inv.id)
        .await?
        .into_iter()
        .map(|l| LineRow {
            id: l.id,
            line_no: l.line_no,
            description: l.description,
            quantity: l.quantity,
            unit_price_raw: money::group(l.unit_price, locale),
            unit_price: rp(l.unit_price, locale),
            total: rp(l.line_total, locale),
            coverage: l.coverage.code(),
            coverage_id: l.coverage.message_id(),
        })
        .collect();
    let allocations = billing::allocations(conn, inv.id)
        .await?
        .into_iter()
        .map(|a| AllocRow {
            id: a.id,
            date: date_text(a.paid_on),
            method_id: a.method.message_id(),
            amount: rp(a.amount, locale),
            from_deposit: a.from_deposit,
            void: a.voided || a.payment_voided,
        })
        .collect();
    let (kind, value) = match inv.discount_type {
        DiscountType::None => ("none", String::new()),
        DiscountType::Percent => ("percent", money::percent_text(inv.discount_value)),
        DiscountType::Amount => ("amount", money::group(inv.discount_value, locale)),
    };
    Ok(InvoiceView {
        id: inv.id,
        number: inv.number.clone().unwrap_or_default(),
        status_id: inv.status.message_id(),
        is_draft: inv.status == InvoiceStatus::Draft,
        payable: matches!(
            inv.status,
            InvoiceStatus::Issued | InvoiceStatus::PartiallyPaid
        ),
        lines,
        subtotal: rp(inv.subtotal, locale),
        discount_kind: kind,
        discount_value: value,
        discount: rp(inv.discount_amount, locale),
        total: rp(inv.total, locale),
        paid: rp(inv.paid, locale),
        due: rp(inv.due(), locale),
        due_raw: money::group(inv.due(), locale),
        tips: inv.tips.clone().unwrap_or_default(),
        allocations,
    })
}

pub struct VoidRow {
    pub number: String,
    pub reason: String,
}

#[derive(Template)]
#[template(path = "visit_fee.html")]
struct FeePage {
    l: Layout,
    s: Shell,
    invoice: Option<InvoiceView>,
    voided: Vec<VoidRow>,
    deposit: String,
    tips: Vec<(i64, String)>,
    methods: Vec<(&'static str, &'static str)>,
    today: String,
    error: Option<String>,
    /// The invoice can be printed (issued, not void).
    printable: bool,
    /// The current nota: (number, out of date).
    nota: Option<(String, bool)>,
}

impl FeePage {
    /// A consent is missing and the invoice is not issued yet: that comes first.
    fn consent_first(&self) -> bool {
        self.s.needed.contains(&"consent") && self.invoice.as_ref().is_none_or(|i| i.is_draft)
    }

    fn issue_help(&self) -> &'static str {
        if self.consent_first() {
            "inv-issue-help-consent"
        } else {
            "inv-issue-help"
        }
    }
}

pub async fn fee_page(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let locale = ctx.user.locale;
    let mut tx = state.db.begin().await?;
    let Some((head, mut s)) = shell(&mut tx, &ctx, id, "fee", q.msg.as_deref()).await? else {
        return Ok(not_found(&ctx));
    };
    let all = billing::invoices_for_visit(&mut tx, head.id).await?;
    let current = all.iter().find(|i| i.status != InvoiceStatus::Void);
    let invoice = match current {
        Some(i) => Some(invoice_view(&mut tx, i, locale).await?),
        None => None,
    };
    let printable = current.is_some_and(|i| i.status.is_issued());
    let nota = match current {
        Some(i) if printable => super::documents::nota_state(&mut tx, i.id).await?,
        _ => None,
    };
    let deposit = billing::deposit_balance(&mut tx, head.patient_id).await?;
    let tips = catalogue::templates(&mut tx, Some(TemplateKind::Tips), true)
        .await?
        .into_iter()
        .map(|t| (t.id, t.title))
        .collect();
    tx.commit().await?;
    // Billing is not clinical content: open on finalized visits too (D-084).
    s.editable = true;
    let today = today_wib();
    render(&FeePage {
        l: Layout::for_ctx(&ctx),
        s,
        invoice,
        voided: all
            .iter()
            .filter(|i| i.status == InvoiceStatus::Void)
            .map(|i| VoidRow {
                number: i.number.clone().unwrap_or_default(),
                reason: i.void_reason.clone().unwrap_or_default(),
            })
            .collect(),
        deposit: rp(deposit, locale),
        tips,
        methods: Method::ALL
            .iter()
            .map(|m| (m.code(), m.message_id()))
            .collect(),
        today: format!(
            "{:04}-{:02}-{:02}",
            today.year(),
            u8::from(today.month()),
            today.day()
        ),
        error: error_text(&ctx.tr(), q.err.as_deref()),
        printable,
        nota,
    })
}

fn fee_url(visit_id: i64, msg: &str) -> String {
    format!("/visits/{visit_id}/fee?msg={msg}")
}

fn fee_err(visit_id: i64, err: &str) -> String {
    format!("/visits/{visit_id}/fee?err={err}")
}

/// Where an invoice's pages are: its visit's fee step, else the patient's billing page.
async fn back_of(
    conn: &mut sqlx::PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Option<(Option<i64>, i64)>> {
    Ok(billing::invoice(conn, invoice_id)
        .await?
        .map(|i| (i.visit_id, i.patient_id)))
}

fn back_url(back: (Option<i64>, i64), ok: &str, out: &Outcome) -> String {
    let (key, val) = match out {
        Outcome::Done(_) => ("msg", ok),
        Outcome::Invalid(e) => ("err", *e),
        Outcome::NotFound => ("err", "error-not-found"),
    };
    match back {
        (Some(v), _) => format!("/visits/{v}/fee?{key}={val}"),
        (None, p) => format!("/patients/{p}/billing?{key}={val}"),
    }
}

/// `POST /visits/{id}/invoice`: creates the visit's invoice from its procedures.
pub async fn invoice_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(head) = visits::head(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    match billing::create_for_visit(&mut tx, &ctx.user, &ctx.client, &head).await? {
        Outcome::Done(_) => {
            tx.commit().await?;
            Ok(see_other(&headers, &fee_url(id, "inv_saved")))
        }
        Outcome::Invalid(e) => Ok(see_other(&headers, &fee_err(id, e))),
        Outcome::NotFound => Ok(not_found(&ctx)),
    }
}

#[derive(Deserialize)]
pub struct InvoiceActForm {
    action: String,
    #[serde(default)]
    line_id: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    quantity: String,
    #[serde(default)]
    unit_price: String,
    #[serde(default)]
    coverage: String,
    #[serde(default)]
    discount_kind: String,
    #[serde(default)]
    discount_value: String,
    #[serde(default)]
    tips: String,
    #[serde(default)]
    tips_template: String,
    #[serde(default)]
    reason: String,
    #[serde(default)]
    amount: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    paid_on: String,
    #[serde(default)]
    reference: String,
}

/// `POST /invoices/{id}`: every change to an invoice, by `action`: `from_procedures`,
/// `add_line`, `update_line`, `remove_line`, `discount`, `issue`, `void`, `pay`.
pub async fn invoice_act(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<InvoiceActForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(back) = back_of(&mut tx, id).await? else {
        return Ok(not_found(&ctx));
    };
    let (u, c) = (&ctx.user, &ctx.client);
    let line = billing::LineForm {
        description: f.description.clone(),
        quantity: f.quantity.clone(),
        unit_price: f.unit_price.clone(),
        coverage: f.coverage.clone(),
    };
    let line_id: i64 = f.line_id.trim().parse().unwrap_or(0);
    let (out, ok) = match f.action.as_str() {
        "from_procedures" => (
            billing::add_from_procedures(&mut tx, u, c, id).await?,
            "inv_saved",
        ),
        "add_line" => (
            billing::add_line(&mut tx, u, c, id, &line).await?,
            "inv_saved",
        ),
        "update_line" => (
            billing::update_line(&mut tx, u, c, id, line_id, &line).await?,
            "inv_saved",
        ),
        "remove_line" => (
            billing::remove_line(&mut tx, u, c, id, line_id).await?,
            "inv_saved",
        ),
        "discount" => {
            let tips = super::visit_finish::template_text(
                &mut tx,
                &f.tips,
                &f.tips_template,
                TemplateKind::Tips,
            )
            .await?;
            (
                billing::set_discount_and_tips(
                    &mut tx,
                    u,
                    c,
                    id,
                    f.discount_kind.trim(),
                    &f.discount_value,
                    &tips,
                )
                .await?,
                "inv_saved",
            )
        }
        "issue" => (
            billing::issue(&mut tx, u, c, id, today_wib()).await?,
            "inv_issued",
        ),
        "void" => (
            billing::void_invoice(&mut tx, u, c, id, &f.reason).await?,
            "inv_void",
        ),
        "pay" => {
            let form = billing::PaymentForm {
                amount: f.amount.clone(),
                method: f.method.clone(),
                paid_on: f.paid_on.clone(),
                reference: f.reference.clone(),
            };
            (
                billing::record_payment(&mut tx, u, c, back.1, Some(id), &form, today_wib())
                    .await?,
                "paid",
            )
        }
        _ => return Ok(error_page_tr(StatusCode::BAD_REQUEST, ctx.tr())),
    };
    if matches!(out, Outcome::Done(_)) {
        tx.commit().await?;
    }
    Ok(see_other(&headers, &back_url(back, ok, &out)))
}

#[derive(Deserialize)]
pub struct VoidForm {
    #[serde(default)]
    reason: String,
}

/// `POST /payments/{id}/void`.
pub async fn payment_void(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<VoidForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(patient) = sqlx::query_scalar!("SELECT patient_id FROM payment WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(not_found(&ctx));
    };
    let out = billing::void_payment(&mut tx, &ctx.user, &ctx.client, id, &f.reason).await?;
    if matches!(out, Outcome::Done(_)) {
        tx.commit().await?;
    }
    Ok(see_other(
        &headers,
        &back_url((None, patient), "pay_void", &out),
    ))
}

/// `POST /allocations/{id}/void`: e.g. a deposit applied that was meant for something else.
pub async fn allocation_void(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<VoidForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let Some(invoice_id) = sqlx::query_scalar!(
        "SELECT invoice_id FROM payment_allocation WHERE id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(not_found(&ctx));
    };
    let Some(back) = back_of(&mut tx, invoice_id).await? else {
        return Ok(not_found(&ctx));
    };
    let out = billing::void_allocation(&mut tx, &ctx.user, &ctx.client, id, &f.reason).await?;
    if matches!(out, Outcome::Done(_)) {
        tx.commit().await?;
    }
    Ok(see_other(&headers, &back_url(back, "pay_void", &out)))
}

// --- The patient's billing page --------------------------------------------------------------

pub struct InvoiceRow {
    pub number: String,
    pub visit_id: Option<i64>,
    pub status_id: &'static str,
    pub total: String,
    pub due: String,
}

pub struct PaymentRowView {
    pub id: i64,
    pub date: String,
    pub method_id: &'static str,
    pub amount: String,
    pub unallocated: String,
    pub is_deposit: bool,
    pub reference: String,
    pub void: bool,
    pub void_reason: String,
    pub received_by: String,
}

#[derive(Template)]
#[template(path = "patient_billing.html")]
struct BillingPage {
    l: Layout,
    id: i64,
    patient_no: String,
    name: String,
    deposit: String,
    outstanding: String,
    invoices: Vec<InvoiceRow>,
    payments: Vec<PaymentRowView>,
    methods: Vec<(&'static str, &'static str)>,
    msg: String,
    error: Option<String>,
}

pub async fn patient_billing(
    State(state): State<AppState>,
    ctx: Ctx,
    Path(id): Path<i64>,
    Query(q): Query<MsgQuery>,
) -> Result {
    let locale = ctx.user.locale;
    let mut tx = state.db.begin().await?;
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM patient WHERE id = $1) AS "e!""#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Ok(not_found(&ctx));
    }
    let (patient_no, name) = super::visits::patient_name(&mut tx, id).await?;
    let invoices = billing::invoices_for_patient(&mut tx, id).await?;
    let payments = billing::payments_for_patient(&mut tx, id).await?;
    let deposit = payments.iter().map(|p| p.unallocated).sum();
    let outstanding = billing::outstanding(&mut tx, id).await?;
    let mut e = ctx
        .client
        .stamp(crate::audit::AuditEntry::new(
            crate::audit::AuditAction::View,
        ))
        .entity("patient_billing", Some(id));
    e.user_id = Some(ctx.user.id);
    e.patient_id = Some(id);
    crate::audit::record(&mut tx, &e).await?;
    tx.commit().await?;
    let tr = ctx.tr();
    let msg = match q.msg.as_deref() {
        Some("deposit") => tr.t("pay-msg-recorded"),
        Some("pay_void") => tr.t("pay-msg-void"),
        _ => String::new(),
    };
    render(&BillingPage {
        l: Layout::for_ctx(&ctx),
        id,
        patient_no,
        name,
        deposit: rp(deposit, locale),
        outstanding: rp(outstanding, locale),
        invoices: invoices
            .iter()
            .map(|i| InvoiceRow {
                number: i.number.clone().unwrap_or_default(),
                visit_id: i.visit_id,
                status_id: i.status.message_id(),
                total: rp(i.total, locale),
                due: rp(i.due(), locale),
            })
            .collect(),
        payments: payments
            .into_iter()
            .map(|p| PaymentRowView {
                id: p.id,
                date: date_text(p.paid_on),
                method_id: p.method.message_id(),
                amount: rp(p.amount, locale),
                unallocated: rp(p.unallocated, locale),
                is_deposit: p.is_deposit,
                reference: p.reference.unwrap_or_default(),
                void: p.voided,
                void_reason: p.void_reason.unwrap_or_default(),
                received_by: p.received_by,
            })
            .collect(),
        methods: Method::ALL
            .iter()
            .map(|m| (m.code(), m.message_id()))
            .collect(),
        msg,
        error: error_text(&tr, q.err.as_deref()),
    })
}

#[derive(Deserialize)]
pub struct DepositForm {
    #[serde(default)]
    amount: String,
    #[serde(default)]
    method: String,
    #[serde(default)]
    paid_on: String,
    #[serde(default)]
    reference: String,
}

/// `POST /patients/{id}/deposits`: a deposit (*DP*) on the patient (BIL-05).
pub async fn deposit_add(
    State(state): State<AppState>,
    headers: HeaderMap,
    ctx: Ctx,
    Path(id): Path<i64>,
    Form(f): Form<DepositForm>,
) -> Result {
    let mut tx = state.db.begin().await?;
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM patient WHERE id = $1) AS "e!""#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Ok(not_found(&ctx));
    }
    let form = billing::PaymentForm {
        amount: f.amount,
        method: f.method,
        paid_on: f.paid_on,
        reference: f.reference,
    };
    let out = billing::record_payment(
        &mut tx,
        &ctx.user,
        &ctx.client,
        id,
        None,
        &form,
        today_wib(),
    )
    .await?;
    if matches!(out, Outcome::Done(_)) {
        tx.commit().await?;
    }
    Ok(see_other(&headers, &back_url((None, id), "deposit", &out)))
}

/// For the patient overview (Admin): (deposit, outstanding) as text.
pub async fn balances(
    conn: &mut sqlx::PgConnection,
    patient_id: i64,
    locale: Locale,
) -> anyhow::Result<(String, String)> {
    let deposit = billing::deposit_balance(conn, patient_id).await?;
    let outstanding = billing::outstanding(conn, patient_id).await?;
    Ok((rp(deposit, locale), rp(outstanding, locale)))
}
