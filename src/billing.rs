//! Billing (BIL-02–06, MR-13; D-023–D-025, D-035, D-082, D-084): one invoice per visit,
//! lines from procedures or typed, discount, issue with a gapless number, payments,
//! deposits and voids. Admin only (D-024, SR-12).
//!
//! Money arithmetic lives in [`crate::money`]. A deposit is any part of a non-void payment
//! not allocated to a non-void invoice: a *DP* recorded on the patient, or an overpayment.

use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::money::{self, Discount, TotalsError};
use crate::patients::identity::Insurance;
use crate::visits::{self, VisitHead, procedures, teeth};

pub const MAX_LINES: i64 = 50;
pub const MAX_REASON: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "invoice_status", rename_all = "snake_case")]
pub enum InvoiceStatus {
    Draft,
    Issued,
    PartiallyPaid,
    Paid,
    Void,
}

impl InvoiceStatus {
    pub fn message_id(self) -> &'static str {
        match self {
            InvoiceStatus::Draft => "inv-status-draft",
            InvoiceStatus::Issued => "inv-status-unpaid",
            InvoiceStatus::PartiallyPaid => "inv-status-partial",
            InvoiceStatus::Paid => "inv-status-paid",
            InvoiceStatus::Void => "inv-status-void",
        }
    }

    pub fn is_issued(self) -> bool {
        matches!(
            self,
            InvoiceStatus::Issued | InvoiceStatus::PartiallyPaid | InvoiceStatus::Paid
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "coverage", rename_all = "snake_case")]
pub enum Coverage {
    SelfPay,
    Bpjs,
}

impl Coverage {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "self_pay" => Some(Coverage::SelfPay),
            "bpjs" => Some(Coverage::Bpjs),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Coverage::SelfPay => "self_pay",
            Coverage::Bpjs => "bpjs",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Coverage::SelfPay => "inv-coverage-self-pay",
            Coverage::Bpjs => "inv-coverage-bpjs",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "discount_type", rename_all = "snake_case")]
pub enum DiscountType {
    None,
    Percent,
    Amount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "payment_method", rename_all = "snake_case")]
pub enum Method {
    Cash,
    BankTransfer,
    Qris,
}

impl Method {
    pub const ALL: [Method; 3] = [Method::Cash, Method::BankTransfer, Method::Qris];

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.code() == s)
    }

    pub fn code(self) -> &'static str {
        match self {
            Method::Cash => "cash",
            Method::BankTransfer => "bank_transfer",
            Method::Qris => "qris",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Method::Cash => "pay-method-cash",
            Method::BankTransfer => "pay-method-transfer",
            Method::Qris => "pay-method-qris",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Invoice {
    pub id: i64,
    pub number: Option<String>,
    pub patient_id: i64,
    pub visit_id: Option<i64>,
    pub status: InvoiceStatus,
    pub subtotal: i64,
    pub discount_type: DiscountType,
    /// Hundredths of a percent, or rupiah.
    pub discount_value: i64,
    pub discount_amount: i64,
    pub total: i64,
    pub tips: Option<String>,
    pub issued_at: Option<OffsetDateTime>,
    pub voided_at: Option<OffsetDateTime>,
    pub void_reason: Option<String>,
    /// Σ effective allocations.
    pub paid: i64,
}

impl Invoice {
    pub fn due(&self) -> i64 {
        if self.status == InvoiceStatus::Void {
            0
        } else {
            (self.total - self.paid).max(0)
        }
    }

    pub fn discount(&self) -> Discount {
        match self.discount_type {
            DiscountType::None => Discount::None,
            DiscountType::Percent => Discount::Percent(self.discount_value),
            DiscountType::Amount => Discount::Amount(self.discount_value),
        }
    }
}

async fn load_invoices(
    conn: &mut PgConnection,
    by_id: Option<i64>,
    by_visit: Option<i64>,
    by_patient: Option<i64>,
) -> anyhow::Result<Vec<Invoice>> {
    let rows = sqlx::query!(
        r#"SELECT i.id, i.number, i.patient_id, i.visit_id, i.status AS "status: InvoiceStatus",
                  i.subtotal, i.discount_type AS "discount_type: DiscountType",
                  (CASE WHEN i.discount_type = 'percent' THEN i.discount_value * 100
                        ELSE i.discount_value END)::bigint AS "discount_value!",
                  i.discount_amount, i.total, i.tips, i.issued_at, i.voided_at, i.void_reason,
                  coalesce((SELECT sum(a.amount) FROM payment_allocation a
                            JOIN payment p ON p.id = a.payment_id
                            WHERE a.invoice_id = i.id AND a.voided_at IS NULL
                              AND p.voided_at IS NULL), 0)::bigint AS "paid!"
           FROM invoice i
           WHERE ($1::bigint IS NULL OR i.id = $1)
             AND ($2::bigint IS NULL OR i.visit_id = $2)
             AND ($3::bigint IS NULL OR i.patient_id = $3)
           ORDER BY i.id DESC"#,
        by_id,
        by_visit,
        by_patient
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Invoice {
            id: r.id,
            number: r.number,
            patient_id: r.patient_id,
            visit_id: r.visit_id,
            status: r.status,
            subtotal: r.subtotal,
            discount_type: r.discount_type,
            discount_value: r.discount_value,
            discount_amount: r.discount_amount,
            total: r.total,
            tips: r.tips,
            issued_at: r.issued_at,
            voided_at: r.voided_at,
            void_reason: r.void_reason,
            paid: r.paid,
        })
        .collect())
}

pub async fn invoice(conn: &mut PgConnection, id: i64) -> anyhow::Result<Option<Invoice>> {
    Ok(load_invoices(conn, Some(id), None, None).await?.pop())
}

/// Every invoice of the visit, newest first (void ones included).
pub async fn invoices_for_visit(
    conn: &mut PgConnection,
    visit_id: i64,
) -> anyhow::Result<Vec<Invoice>> {
    load_invoices(conn, None, Some(visit_id), None).await
}

pub async fn invoices_for_patient(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<Vec<Invoice>> {
    load_invoices(conn, None, None, Some(patient_id)).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: i64,
    pub line_no: i16,
    pub description: String,
    pub visit_procedure_id: Option<i64>,
    pub price_item_id: Option<i64>,
    pub quantity: i16,
    pub unit_price: i64,
    pub line_total: i64,
    pub coverage: Coverage,
}

pub async fn lines(conn: &mut PgConnection, invoice_id: i64) -> anyhow::Result<Vec<Line>> {
    Ok(sqlx::query_as!(
        Line,
        r#"SELECT id, line_no, description, visit_procedure_id, price_item_id, quantity,
                  unit_price, line_total, coverage AS "coverage: Coverage"
           FROM invoice_line WHERE invoice_id = $1 ORDER BY line_no"#,
        invoice_id
    )
    .fetch_all(conn)
    .await?)
}

pub struct AllocationRow {
    pub id: i64,
    pub payment_id: i64,
    pub amount: i64,
    pub method: Method,
    pub paid_on: Date,
    pub reference: Option<String>,
    /// The money came from a deposit (a DP, or another invoice's overpayment).
    pub from_deposit: bool,
    pub voided: bool,
    pub payment_voided: bool,
}

pub async fn allocations(
    conn: &mut PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Vec<AllocationRow>> {
    Ok(sqlx::query_as!(
        AllocationRow,
        r#"SELECT a.id, a.payment_id, a.amount, p.method AS "method: Method", p.paid_on,
                  p.reference,
                  a.from_deposit,
                  a.voided_at IS NOT NULL AS "voided!", p.voided_at IS NOT NULL AS "payment_voided!"
           FROM payment_allocation a JOIN payment p ON p.id = a.payment_id
           WHERE a.invoice_id = $1 ORDER BY a.id"#,
        invoice_id
    )
    .fetch_all(conn)
    .await?)
}

pub struct PaymentRow {
    pub id: i64,
    pub amount: i64,
    pub method: Method,
    pub paid_on: Date,
    pub reference: Option<String>,
    pub is_deposit: bool,
    pub voided: bool,
    pub void_reason: Option<String>,
    /// Part not allocated to an invoice (deposit left).
    pub unallocated: i64,
    pub received_by: String,
}

pub async fn payments_for_patient(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<Vec<PaymentRow>> {
    Ok(sqlx::query_as!(
        PaymentRow,
        r#"SELECT p.id, p.amount, p.method AS "method: Method", p.paid_on, p.reference,
                  p.is_deposit, p.voided_at IS NOT NULL AS "voided!", p.void_reason,
                  (CASE WHEN p.voided_at IS NOT NULL THEN 0
                        ELSE p.amount - coalesce((
                            SELECT sum(a.amount) FROM payment_allocation a
                            JOIN invoice i ON i.id = a.invoice_id
                            WHERE a.payment_id = p.id AND a.voided_at IS NULL
                              AND i.status <> 'void'), 0) END)::bigint AS "unallocated!",
                  u.display_name AS received_by
           FROM payment p JOIN app_user u ON u.id = p.received_by
           WHERE p.patient_id = $1 ORDER BY p.id DESC"#,
        patient_id
    )
    .fetch_all(conn)
    .await?)
}

/// The patient's deposit balance (BIL-05).
pub async fn deposit_balance(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<i64> {
    Ok(payments_for_patient(conn, patient_id)
        .await?
        .iter()
        .map(|p| p.unallocated)
        .sum())
}

/// Amount due on the patient's issued invoices.
pub async fn outstanding(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<i64> {
    Ok(invoices_for_patient(conn, patient_id)
        .await?
        .iter()
        .filter(|i| i.status.is_issued())
        .map(Invoice::due)
        .sum())
}

pub struct Unpaid {
    pub invoice_id: i64,
    pub number: String,
    pub visit_id: Option<i64>,
    pub patient_id: i64,
    pub patient_no: String,
    pub name: String,
    pub due: i64,
}

/// Issued invoices with an amount due, for the Admin dashboard.
pub async fn unpaid(conn: &mut PgConnection) -> anyhow::Result<Vec<Unpaid>> {
    let rows = sqlx::query!(
        r#"SELECT i.id, i.number AS "number!", i.visit_id, i.patient_id, p.patient_no,
                  pv.full_name,
                  (i.total - coalesce((SELECT sum(a.amount) FROM payment_allocation a
                                       JOIN payment y ON y.id = a.payment_id
                                       WHERE a.invoice_id = i.id AND a.voided_at IS NULL
                                         AND y.voided_at IS NULL), 0))::bigint AS "due!"
           FROM invoice i JOIN patient p ON p.id = i.patient_id
           JOIN patient_version pv ON pv.id = p.current_version_id
           WHERE i.status IN ('issued', 'partially_paid')
           ORDER BY i.issued_at"#
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Unpaid {
            invoice_id: r.id,
            number: r.number,
            visit_id: r.visit_id,
            patient_id: r.patient_id,
            patient_no: r.patient_no,
            name: r.full_name,
            due: r.due,
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The id of the invoice (or payment) concerned.
    Done(i64),
    NotFound,
    /// Message id of the problem.
    Invalid(&'static str),
}

fn entry(
    actor: &User,
    client: &ClientInfo,
    action: AuditAction,
    entity: &str,
    id: i64,
    patient_id: i64,
    fields: &[&str],
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity(entity, Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e.changed_fields = Some(fields.iter().map(|f| (*f).to_owned()).collect());
    e
}

/// Billing changes of one patient run one at a time (payments, allocations, issuing).
async fn lock_patient(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<()> {
    sqlx::query_scalar!(
        "SELECT id FROM patient WHERE id = $1 FOR UPDATE",
        patient_id
    )
    .fetch_one(conn)
    .await?;
    Ok(())
}

/// Recomputes a draft's totals from its lines; refuses when a fixed discount would exceed
/// the subtotal (SR-10).
async fn recompute_draft(
    conn: &mut PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Result<(), ()>> {
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(Err(()));
    };
    let totals: Vec<i64> = lines(conn, invoice_id)
        .await?
        .iter()
        .map(|l| l.line_total)
        .collect();
    let Ok(t) = money::totals(&totals, inv.discount()) else {
        return Ok(Err(()));
    };
    sqlx::query!(
        r#"UPDATE invoice SET subtotal = $2, discount_amount = $3, total = $4, updated_at = now()
           WHERE id = $1"#,
        invoice_id,
        t.subtotal,
        t.discount,
        t.total
    )
    .execute(conn)
    .await?;
    Ok(Ok(()))
}

/// Sets an issued invoice's status from its payments (SR-11).
async fn recompute_status(conn: &mut PgConnection, invoice_id: i64) -> anyhow::Result<()> {
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(());
    };
    if !inv.status.is_issued() {
        return Ok(());
    }
    let status = if inv.paid >= inv.total {
        InvoiceStatus::Paid
    } else if inv.paid > 0 {
        InvoiceStatus::PartiallyPaid
    } else {
        InvoiceStatus::Issued
    };
    if status != inv.status {
        sqlx::query!(
            "UPDATE invoice SET status = $2, updated_at = now() WHERE id = $1",
            invoice_id,
            status as InvoiceStatus
        )
        .execute(conn)
        .await?;
    }
    Ok(())
}

/// Line text and default price for a procedure of the visit (D-084).
struct ProcLine {
    procedure_id: i64,
    description: String,
    price_item_id: Option<i64>,
    quantity: i16,
    unit_price: i64,
    coverage: Coverage,
}

async fn procedure_lines(
    conn: &mut PgConnection,
    head: &VisitHead,
) -> anyhow::Result<Vec<(i16, ProcLine)>> {
    let visit_day = crate::web::local_date(head.visit_at);
    let mut out = vec![];
    for p in procedures::list(conn, head.revision_id).await? {
        let teeth = teeth::picks_text(&p.teeth);
        let mut description = p.display_name().to_owned();
        if !teeth.is_empty() {
            description = format!("{description} ({teeth})");
        }
        let description: String = description.chars().take(300).collect();
        let unit_price = match p.price_item_id {
            Some(item) => crate::catalogue::suggested_price_on(conn, item, visit_day)
                .await?
                .unwrap_or(0),
            None => 0,
        };
        let coverage = if head.insurance == Insurance::Bpjs && p.bpjs_covered {
            Coverage::Bpjs
        } else {
            Coverage::SelfPay
        };
        out.push((
            p.seq,
            ProcLine {
                procedure_id: p.id,
                description,
                price_item_id: p.price_item_id,
                quantity: p.quantity,
                unit_price,
                coverage,
            },
        ));
    }
    Ok(out)
}

async fn insert_line(conn: &mut PgConnection, invoice_id: i64, l: &ProcLine) -> anyhow::Result<()> {
    let total = match l.coverage {
        Coverage::Bpjs => 0,
        Coverage::SelfPay => i64::from(l.quantity) * l.unit_price,
    };
    sqlx::query!(
        r#"INSERT INTO invoice_line (invoice_id, line_no, description, visit_procedure_id,
                                     price_item_id, quantity, unit_price, line_total, coverage)
           VALUES ($1, (SELECT coalesce(max(line_no), 0) + 1 FROM invoice_line
                        WHERE invoice_id = $1), $2, $3, $4, $5, $6, $7, $8)"#,
        invoice_id,
        l.description,
        Some(l.procedure_id).filter(|id| *id > 0),
        l.price_item_id,
        l.quantity,
        l.unit_price,
        total,
        l.coverage as Coverage
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// The visit's invoice that is not void, if any.
pub async fn current_for_visit(
    conn: &mut PgConnection,
    visit_id: i64,
) -> anyhow::Result<Option<Invoice>> {
    Ok(invoices_for_visit(conn, visit_id)
        .await?
        .into_iter()
        .find(|i| i.status != InvoiceStatus::Void))
}

/// Creates the visit's invoice with a line per procedure (BIL-02), or returns the one
/// that exists.
pub async fn create_for_visit(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    lock_patient(conn, head.patient_id).await?;
    if let Some(i) = current_for_visit(conn, head.id).await? {
        return Ok(Outcome::Done(i.id));
    }
    let id = sqlx::query_scalar!(
        r#"INSERT INTO invoice (patient_id, visit_id, created_by, updated_by)
           VALUES ($1, $2, $3, $3) RETURNING id"#,
        head.patient_id,
        head.id,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    for (_, l) in procedure_lines(conn, head).await? {
        insert_line(conn, id, &l).await?;
    }
    let _ = recompute_draft(conn, id).await?;
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Create,
            "invoice",
            id,
            head.patient_id,
            &["invoice"],
        ),
    )
    .await?;
    Ok(Outcome::Done(id))
}

/// Loads a draft invoice for a change, with its visit's head.
async fn draft(
    conn: &mut PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Result<Invoice, Outcome>> {
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(Err(Outcome::NotFound));
    };
    lock_patient(conn, inv.patient_id).await?;
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(Err(Outcome::NotFound));
    };
    if inv.status != InvoiceStatus::Draft {
        return Ok(Err(Outcome::Invalid("inv-error-issued")));
    }
    Ok(Ok(inv))
}

/// Adds lines for the visit's procedures not on the invoice yet (matched by procedure
/// number, which an amendment keeps).
pub async fn add_from_procedures(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
) -> anyhow::Result<Outcome> {
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    let Some(visit_id) = inv.visit_id else {
        return Ok(Outcome::NotFound);
    };
    let Some(head) = visits::head(conn, visit_id).await? else {
        return Ok(Outcome::NotFound);
    };
    let on_invoice: Vec<i16> = sqlx::query_scalar!(
        r#"SELECT p.seq FROM invoice_line l JOIN visit_procedure p ON p.id = l.visit_procedure_id
           WHERE l.invoice_id = $1"#,
        invoice_id
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut added = 0;
    for (seq, l) in procedure_lines(conn, &head).await? {
        if !on_invoice.contains(&seq) {
            insert_line(conn, invoice_id, &l).await?;
            added += 1;
        }
    }
    if added > 0 {
        if recompute_draft(conn, invoice_id).await?.is_err() {
            return Ok(Outcome::Invalid("inv-error-discount-too-large"));
        }
        audit::record(
            conn,
            &entry(
                actor,
                client,
                AuditAction::Update,
                "invoice",
                invoice_id,
                inv.patient_id,
                &["lines"],
            ),
        )
        .await?;
    }
    Ok(Outcome::Done(invoice_id))
}

#[derive(Debug, Clone, Default)]
pub struct LineForm {
    pub description: String,
    pub quantity: String,
    pub unit_price: String,
    pub coverage: String,
}

fn parse_line(f: &LineForm) -> Result<(String, i16, i64, Coverage), &'static str> {
    let description = f.description.trim().to_owned();
    if description.is_empty() {
        return Err("inv-error-description");
    }
    if description.chars().count() > 300 {
        return Err("visit-error-too-long");
    }
    let quantity = f
        .quantity
        .trim()
        .parse::<i16>()
        .ok()
        .filter(|q| (1..=99).contains(q))
        .ok_or("proc-error-quantity")?;
    let unit_price = money::parse(&f.unit_price).ok_or("money-error-amount")?;
    let coverage = Coverage::parse(f.coverage.trim()).ok_or("inv-error-coverage")?;
    Ok((description, quantity, unit_price, coverage))
}

/// Adds a typed line (BIL-02: free description and price).
pub async fn add_line(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    f: &LineForm,
) -> anyhow::Result<Outcome> {
    let (description, quantity, unit_price, coverage) = match parse_line(f) {
        Ok(v) => v,
        Err(e) => return Ok(Outcome::Invalid(e)),
    };
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    if lines(conn, invoice_id).await?.len() as i64 >= MAX_LINES {
        return Ok(Outcome::Invalid("inv-error-too-many"));
    }
    insert_line(
        conn,
        invoice_id,
        &ProcLine {
            procedure_id: 0,
            description,
            price_item_id: None,
            quantity,
            unit_price,
            coverage,
        },
    )
    .await?;
    if recompute_draft(conn, invoice_id).await?.is_err() {
        return Ok(Outcome::Invalid("inv-error-discount-too-large"));
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Update,
            "invoice",
            invoice_id,
            inv.patient_id,
            &["lines"],
        ),
    )
    .await?;
    Ok(Outcome::Done(invoice_id))
}

/// Changes a line's description, quantity, price and coverage (D-025: any price).
pub async fn update_line(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    line_id: i64,
    f: &LineForm,
) -> anyhow::Result<Outcome> {
    let (description, quantity, unit_price, coverage) = match parse_line(f) {
        Ok(v) => v,
        Err(e) => return Ok(Outcome::Invalid(e)),
    };
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    let total = match coverage {
        Coverage::Bpjs => 0,
        Coverage::SelfPay => i64::from(quantity) * unit_price,
    };
    let n = sqlx::query!(
        r#"UPDATE invoice_line SET description = $3, quantity = $4, unit_price = $5,
               line_total = $6, coverage = $7
           WHERE id = $1 AND invoice_id = $2"#,
        line_id,
        invoice_id,
        description,
        quantity,
        unit_price,
        total,
        coverage as Coverage
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::NotFound);
    }
    if recompute_draft(conn, invoice_id).await?.is_err() {
        return Ok(Outcome::Invalid("inv-error-discount-too-large"));
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Update,
            "invoice_line",
            line_id,
            inv.patient_id,
            &["description", "quantity", "unit_price", "coverage"],
        ),
    )
    .await?;
    Ok(Outcome::Done(invoice_id))
}

pub async fn remove_line(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    line_id: i64,
) -> anyhow::Result<Outcome> {
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    let n = sqlx::query!(
        "DELETE FROM invoice_line WHERE id = $1 AND invoice_id = $2",
        line_id,
        invoice_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::NotFound);
    }
    if recompute_draft(conn, invoice_id).await?.is_err() {
        return Ok(Outcome::Invalid("inv-error-discount-too-large"));
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Update,
            "invoice_line",
            line_id,
            inv.patient_id,
            &["deleted"],
        ),
    )
    .await?;
    Ok(Outcome::Done(invoice_id))
}

/// Sets the discount (BIL-03) and the tips text. `kind`: `none`, `percent` or `amount`.
pub async fn set_discount_and_tips(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    kind: &str,
    value: &str,
    tips: &str,
) -> anyhow::Result<Outcome> {
    let discount = match kind {
        "none" => Discount::None,
        "percent" => match money::parse_percent(value) {
            Some(h) => Discount::Percent(h),
            None => return Ok(Outcome::Invalid("inv-error-percent")),
        },
        "amount" => match money::parse(value) {
            Some(a) => Discount::Amount(a),
            None => return Ok(Outcome::Invalid("money-error-amount")),
        },
        _ => return Ok(Outcome::Invalid("inv-error-discount")),
    };
    let tips = tips.trim();
    if tips.chars().count() > 2000 {
        return Ok(Outcome::Invalid("visit-error-too-long"));
    }
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    let subtotal: Vec<i64> = lines(conn, invoice_id)
        .await?
        .iter()
        .map(|l| l.line_total)
        .collect();
    let t = match money::totals(&subtotal, discount) {
        Ok(t) => t,
        Err(TotalsError::DiscountTooLarge) => {
            return Ok(Outcome::Invalid("inv-error-discount-too-large"));
        }
    };
    let (dtype, dvalue) = match discount {
        Discount::None => (DiscountType::None, 0_i64),
        Discount::Percent(h) => (DiscountType::Percent, h),
        Discount::Amount(a) => (DiscountType::Amount, a),
    };
    // Percent is stored as a percentage with two decimals.
    let stored = match dtype {
        DiscountType::Percent => format!("{}.{:02}", dvalue / 100, dvalue % 100),
        _ => dvalue.to_string(),
    };
    let tips = Some(tips).filter(|t| !t.is_empty());
    sqlx::query!(
        r#"UPDATE invoice SET discount_type = $2, discount_value = $3::text::numeric,
               discount_amount = $4, subtotal = $5, total = $6, tips = $7,
               updated_at = now(), updated_by = $8
           WHERE id = $1"#,
        invoice_id,
        dtype as DiscountType,
        stored,
        t.discount,
        t.subtotal,
        t.total,
        tips,
        actor.id
    )
    .execute(&mut *conn)
    .await?;
    let mut fields = vec![];
    if inv.discount() != discount {
        fields.push("discount");
    }
    if inv.tips.as_deref() != tips {
        fields.push("tips");
    }
    if !fields.is_empty() {
        audit::record(
            conn,
            &entry(
                actor,
                client,
                AuditAction::Update,
                "invoice",
                invoice_id,
                inv.patient_id,
                &fields,
            ),
        )
        .await?;
    }
    Ok(Outcome::Done(invoice_id))
}

/// The next number of a document type in a year (D-035): the sequence row is locked
/// until the transaction ends, so numbers are gapless.
pub async fn next_number(
    conn: &mut PgConnection,
    doc_type: &str,
    year: i32,
) -> anyhow::Result<i32> {
    Ok(sqlx::query_scalar!(
        r#"INSERT INTO document_sequence (type, year, last_seq) VALUES ($1, $2, 1)
           ON CONFLICT (type, year) DO UPDATE SET last_seq = document_sequence.last_seq + 1
           RETURNING last_seq"#,
        doc_type,
        year
    )
    .fetch_one(conn)
    .await?)
}

/// Applies the patient's deposit to the invoice, oldest payment first, up to the amount
/// due (D-082). Returns the amount applied.
async fn apply_deposit(
    conn: &mut PgConnection,
    actor: &User,
    invoice_id: i64,
    patient_id: i64,
) -> anyhow::Result<i64> {
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(0);
    };
    let mut due = inv.due();
    let mut applied = 0;
    let mut payments = payments_for_patient(conn, patient_id).await?;
    payments.sort_by_key(|p| p.id);
    for p in payments {
        if due == 0 {
            break;
        }
        if p.unallocated <= 0 {
            continue;
        }
        let amount = p.unallocated.min(due);
        sqlx::query!(
            r#"INSERT INTO payment_allocation (payment_id, invoice_id, amount, from_deposit,
                                               created_by)
               VALUES ($1, $2, $3, true, $4)"#,
            p.id,
            invoice_id,
            amount,
            actor.id
        )
        .execute(&mut *conn)
        .await?;
        due -= amount;
        applied += amount;
    }
    Ok(applied)
}

/// Issues a draft (D-082): locks it, assigns `NOTA/<YYYY>/<NNNNN>` and applies the
/// deposit.
pub async fn issue(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    today: Date,
) -> anyhow::Result<Outcome> {
    let inv = match draft(conn, invoice_id).await? {
        Ok(i) => i,
        Err(o) => return Ok(o),
    };
    if lines(conn, invoice_id).await?.is_empty() {
        return Ok(Outcome::Invalid("inv-error-empty"));
    }
    let year = today.year();
    let seq = next_number(conn, "nota", year).await?;
    let number = format!("NOTA/{year:04}/{seq:05}");
    sqlx::query!(
        r#"UPDATE invoice SET status = 'issued', number = $2, issued_at = now(), issued_by = $3,
               updated_at = now(), updated_by = $3
           WHERE id = $1"#,
        invoice_id,
        number,
        actor.id
    )
    .execute(&mut *conn)
    .await?;
    let applied = apply_deposit(conn, actor, invoice_id, inv.patient_id).await?;
    recompute_status(conn, invoice_id).await?;
    let mut fields = vec!["status", "number"];
    if applied > 0 {
        fields.push("deposit_applied");
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Update,
            "invoice",
            invoice_id,
            inv.patient_id,
            &fields,
        ),
    )
    .await?;
    Ok(Outcome::Done(invoice_id))
}

fn check_reason(reason: &str) -> Option<&'static str> {
    let n = reason.trim().chars().count();
    if n == 0 {
        Some("bill-error-reason")
    } else if n > MAX_REASON {
        Some("visit-error-too-long")
    } else {
        None
    }
}

/// Voids an invoice with a reason (D-035: it keeps its number). Its allocations stop
/// counting, so their money returns to the deposit balance.
pub async fn void_invoice(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    reason: &str,
) -> anyhow::Result<Outcome> {
    if let Some(e) = check_reason(reason) {
        return Ok(Outcome::Invalid(e));
    }
    let Some(inv) = invoice(conn, invoice_id).await? else {
        return Ok(Outcome::NotFound);
    };
    lock_patient(conn, inv.patient_id).await?;
    let n = sqlx::query!(
        r#"UPDATE invoice SET status = 'void', voided_at = now(), voided_by = $2,
               void_reason = $3, updated_at = now(), updated_by = $2
           WHERE id = $1 AND status <> 'void'"#,
        invoice_id,
        actor.id,
        reason.trim()
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::Invalid("inv-error-void"));
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Void,
            "invoice",
            invoice_id,
            inv.patient_id,
            &["status"],
        ),
    )
    .await?;
    Ok(Outcome::Done(invoice_id))
}

#[derive(Debug, Clone, Default)]
pub struct PaymentForm {
    pub amount: String,
    pub method: String,
    pub paid_on: String,
    pub reference: String,
}

/// Records a payment (BIL-04): on an issued invoice it is allocated up to the amount due
/// and the rest becomes deposit (SR-11); without an invoice it is a deposit (*DP*).
/// Returns the payment id.
pub async fn record_payment(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    invoice_id: Option<i64>,
    f: &PaymentForm,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(amount) = money::parse(&f.amount).filter(|a| *a > 0) else {
        return Ok(Outcome::Invalid("money-error-amount"));
    };
    let Some(method) = Method::parse(f.method.trim()) else {
        return Ok(Outcome::Invalid("pay-error-method"));
    };
    let paid_on = match f.paid_on.trim() {
        "" => today,
        d => match crate::patients::identity::parse_iso_date(d) {
            Some(d) if d <= today => d,
            _ => return Ok(Outcome::Invalid("pay-error-date")),
        },
    };
    let reference = Some(f.reference.trim()).filter(|r| !r.is_empty());
    if reference.is_some_and(|r| r.chars().count() > 100) {
        return Ok(Outcome::Invalid("visit-error-too-long"));
    }
    lock_patient(conn, patient_id).await?;
    let inv = match invoice_id {
        Some(id) => {
            let Some(inv) = invoice(conn, id).await? else {
                return Ok(Outcome::NotFound);
            };
            if inv.patient_id != patient_id {
                return Ok(Outcome::NotFound);
            }
            if !matches!(
                inv.status,
                InvoiceStatus::Issued | InvoiceStatus::PartiallyPaid
            ) {
                return Ok(Outcome::Invalid("inv-error-not-payable"));
            }
            Some(inv)
        }
        None => None,
    };
    let payment_id = sqlx::query_scalar!(
        r#"INSERT INTO payment (patient_id, amount, method, paid_on, reference, received_by,
                                is_deposit)
           VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id"#,
        patient_id,
        amount,
        method as Method,
        paid_on,
        reference,
        actor.id,
        inv.is_none()
    )
    .fetch_one(&mut *conn)
    .await?;
    if let Some(inv) = &inv {
        let alloc = amount.min(inv.due());
        if alloc > 0 {
            sqlx::query!(
                r#"INSERT INTO payment_allocation (payment_id, invoice_id, amount, created_by)
                   VALUES ($1, $2, $3, $4)"#,
                payment_id,
                inv.id,
                alloc,
                actor.id
            )
            .execute(&mut *conn)
            .await?;
        }
        recompute_status(conn, inv.id).await?;
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Create,
            "payment",
            payment_id,
            patient_id,
            &["amount", "method", "paid_on"],
        ),
    )
    .await?;
    Ok(Outcome::Done(payment_id))
}

/// Voids a payment with a reason; the invoices it paid are recomputed.
pub async fn void_payment(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    payment_id: i64,
    reason: &str,
) -> anyhow::Result<Outcome> {
    if let Some(e) = check_reason(reason) {
        return Ok(Outcome::Invalid(e));
    }
    let Some(patient_id) =
        sqlx::query_scalar!("SELECT patient_id FROM payment WHERE id = $1", payment_id)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(Outcome::NotFound);
    };
    lock_patient(conn, patient_id).await?;
    let n = sqlx::query!(
        r#"UPDATE payment SET voided_at = now(), voided_by = $2, void_reason = $3
           WHERE id = $1 AND voided_at IS NULL"#,
        payment_id,
        actor.id,
        reason.trim()
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::Invalid("pay-error-void"));
    }
    let invoices = sqlx::query_scalar!(
        "SELECT DISTINCT invoice_id FROM payment_allocation WHERE payment_id = $1",
        payment_id
    )
    .fetch_all(&mut *conn)
    .await?;
    for i in invoices {
        recompute_status(conn, i).await?;
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Void,
            "payment",
            payment_id,
            patient_id,
            &["voided_at"],
        ),
    )
    .await?;
    Ok(Outcome::Done(payment_id))
}

/// Voids one allocation (e.g. a deposit applied that was meant for something else, D-082);
/// the money returns to the deposit balance.
pub async fn void_allocation(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    allocation_id: i64,
    reason: &str,
) -> anyhow::Result<Outcome> {
    if let Some(e) = check_reason(reason) {
        return Ok(Outcome::Invalid(e));
    }
    let Some(a) = sqlx::query!(
        r#"SELECT a.invoice_id, i.patient_id FROM payment_allocation a
           JOIN invoice i ON i.id = a.invoice_id WHERE a.id = $1"#,
        allocation_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Outcome::NotFound);
    };
    lock_patient(conn, a.patient_id).await?;
    let n = sqlx::query!(
        r#"UPDATE payment_allocation SET voided_at = now(), voided_by = $2, void_reason = $3
           WHERE id = $1 AND voided_at IS NULL"#,
        allocation_id,
        actor.id,
        reason.trim()
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::Invalid("pay-error-void"));
    }
    recompute_status(conn, a.invoice_id).await?;
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Void,
            "payment_allocation",
            allocation_id,
            a.patient_id,
            &["voided_at"],
        ),
    )
    .await?;
    Ok(Outcome::Done(a.invoice_id))
}
