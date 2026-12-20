//! Issued documents (DOC-01–05, DOC-11; D-033–D-035, D-059, D-085, D-087).
//!
//! Issuing a document freezes every printed value in `document.snapshot`, renders it
//! with [`crate::pdf`] and stores the PDF. A reprint returns the stored PDF, so it is
//! byte-identical whatever changed since (SR-13). Voiding keeps the number and gives a
//! second PDF marked "BATAL"; the original stays retrievable.
//!
//! Content that can still change after printing (a draft's prescription or consent, an
//! invoice's payments) is compared through `content_hash`: the hash of the snapshot's
//! content part, which leaves out the patient's identity, the number and the date.
//! A changed resep or consent voids the printed one (D-087); a changed nota is
//! reported as out of date and can be printed again under the same number.

mod content;
pub mod operational;

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use time::{Date, OffsetDateTime};

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::billing;
use crate::crypto::hex;
use crate::files::{Files, Variant};
use crate::i18n::{Locale, Tr};
use crate::patients::identity::{Pronoun, age_at};
use crate::visits::{VisitHead, VisitStatus};

pub use content::roman;

pub const MAX_REASON: usize = 500;
/// A sick-leave letter covers 1–30 days, starting on the visit date or up to 30 days
/// later (D-087).
pub const SICK_LEAVE_MAX_DAYS: i32 = 30;
pub const SICK_LEAVE_MAX_START_OFFSET: i64 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "document_type", rename_all = "snake_case")]
pub enum DocType {
    Nota,
    Resep,
    SuratSakit,
    Consent,
    VisitSummary,
    SuratRekom,
    NotaBpjs,
    TtProtesa,
    SuratRujukan,
}

impl DocType {
    pub fn code(self) -> &'static str {
        match self {
            DocType::Nota => "nota",
            DocType::Resep => "resep",
            DocType::SuratSakit => "surat_sakit",
            DocType::Consent => "consent",
            DocType::VisitSummary => "visit_summary",
            DocType::SuratRekom => "surat_rekom",
            DocType::NotaBpjs => "nota_bpjs",
            DocType::TtProtesa => "tt_protesa",
            DocType::SuratRujukan => "surat_rujukan",
        }
    }

    /// The number prefix (D-035); a visit summary has no number.
    pub fn prefix(self) -> Option<&'static str> {
        match self {
            DocType::Nota => Some("NOTA"),
            DocType::Resep => Some("RX"),
            DocType::SuratSakit => Some("SKS"),
            DocType::Consent => Some("IC"),
            DocType::VisitSummary => None,
            DocType::SuratRekom => Some("REK"),
            DocType::NotaBpjs => Some("NBPJS"),
            DocType::TtProtesa => Some("TTP"),
            DocType::SuratRujukan => Some("RJK"),
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            DocType::Nota => "doc-type-nota",
            DocType::Resep => "doc-type-resep",
            DocType::SuratSakit => "doc-type-surat-sakit",
            DocType::Consent => "doc-type-consent",
            DocType::VisitSummary => "doc-type-visit-summary",
            DocType::SuratRekom => "doc-type-surat-rekom",
            DocType::NotaBpjs => "doc-type-nota-bpjs",
            DocType::TtProtesa => "doc-type-tt-protesa",
            DocType::SuratRujukan => "doc-type-surat-rujukan",
        }
    }

    /// The Typst template (R1 types only).
    fn template(self) -> &'static str {
        self.code()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "document_status", rename_all = "snake_case")]
pub enum DocStatus {
    Issued,
    Void,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "sick_leave_purpose", rename_all = "snake_case")]
pub enum Purpose {
    Work,
    School,
}

impl Purpose {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "work" => Some(Purpose::Work),
            "school" => Some(Purpose::School),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Document {
    pub id: i64,
    pub doc_type: DocType,
    pub number: Option<String>,
    pub patient_id: i64,
    pub visit_id: Option<i64>,
    pub visit_no: Option<i64>,
    pub revision_id: Option<i64>,
    pub revision_no: Option<i32>,
    pub invoice_id: Option<i64>,
    pub issued_at: OffsetDateTime,
    pub issued_by: String,
    pub status: DocStatus,
    pub replaced_at: Option<OffsetDateTime>,
    pub voided_at: Option<OffsetDateTime>,
    pub void_reason: Option<String>,
    pub void_auto: bool,
    pub content_hash: String,
    pub pdf_storage_key: String,
    pub void_pdf_storage_key: Option<String>,
    pub snapshot: Value,
}

impl Document {
    /// Issued and not replaced by an updated copy.
    pub fn is_current(&self) -> bool {
        self.status == DocStatus::Issued && self.replaced_at.is_none()
    }

    pub fn is_void(&self) -> bool {
        self.status == DocStatus::Void
    }

    /// A file name without patient data: `RX-2026-00001.pdf`, `visit-summary-12.pdf`.
    pub fn file_name(&self, void_copy: bool) -> String {
        let base = match &self.number {
            Some(n) => n.replace('/', "-"),
            None => format!("{}-{}", self.doc_type.code().replace('_', "-"), self.id),
        };
        if void_copy {
            format!("{base}-BATAL.pdf")
        } else {
            format!("{base}.pdf")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done(i64),
    Invalid(&'static str),
    NotFound,
}

/// Which documents to list.
#[derive(Default)]
pub struct Filter {
    pub id: Option<i64>,
    pub patient_id: Option<i64>,
    pub visit_id: Option<i64>,
    pub invoice_id: Option<i64>,
}

/// Documents, newest first.
pub async fn list(conn: &mut PgConnection, f: &Filter) -> anyhow::Result<Vec<Document>> {
    Ok(sqlx::query_as!(
        Document,
        r#"SELECT d.id, d.type AS "doc_type: DocType", d.number, d.patient_id, d.visit_id,
                  v.visit_no AS "visit_no?", d.revision_id, r.revision_no AS "revision_no?",
                  d.invoice_id, d.issued_at, u.display_name AS issued_by,
                  d.status AS "status: DocStatus", d.replaced_at, d.voided_at, d.void_reason,
                  d.void_auto, d.content_hash, d.pdf_storage_key, d.void_pdf_storage_key,
                  d.snapshot
           FROM document d
           JOIN app_user u ON u.id = d.issued_by
           LEFT JOIN visit v ON v.id = d.visit_id
           LEFT JOIN visit_revision r ON r.id = d.revision_id
           WHERE ($1::bigint IS NULL OR d.id = $1)
             AND ($2::bigint IS NULL OR d.patient_id = $2)
             AND ($3::bigint IS NULL OR d.visit_id = $3)
             AND ($4::bigint IS NULL OR d.invoice_id = $4)
           ORDER BY d.issued_at DESC, d.id DESC"#,
        f.id,
        f.patient_id,
        f.visit_id,
        f.invoice_id
    )
    .fetch_all(conn)
    .await?)
}

pub async fn get(conn: &mut PgConnection, id: i64) -> anyhow::Result<Option<Document>> {
    Ok(list(
        conn,
        &Filter {
            id: Some(id),
            ..Filter::default()
        },
    )
    .await?
    .into_iter()
    .next())
}

/// The current (issued, not replaced) document of a type on a visit, newest first.
async fn current_for_visit(
    conn: &mut PgConnection,
    visit_id: i64,
    ty: DocType,
) -> anyhow::Result<Option<Document>> {
    Ok(list(
        conn,
        &Filter {
            visit_id: Some(visit_id),
            ..Filter::default()
        },
    )
    .await?
    .into_iter()
    .find(|d| d.doc_type == ty && d.is_current()))
}

/// The current nota of an invoice.
pub async fn current_nota(
    conn: &mut PgConnection,
    invoice_id: i64,
) -> anyhow::Result<Option<Document>> {
    Ok(list(
        conn,
        &Filter {
            invoice_id: Some(invoice_id),
            ..Filter::default()
        },
    )
    .await?
    .into_iter()
    .find(|d| d.doc_type == DocType::Nota && d.is_current()))
}

// --- Formatting -------------------------------------------------------------------------------

/// `10-12-2026` (as the workbook prints dates).
pub fn dmy(d: Date) -> String {
    format!("{:02}-{:02}-{}", d.day(), u8::from(d.month()), d.year())
}

const MONTHS: [&str; 12] = [
    "pdf-month-1",
    "pdf-month-2",
    "pdf-month-3",
    "pdf-month-4",
    "pdf-month-5",
    "pdf-month-6",
    "pdf-month-7",
    "pdf-month-8",
    "pdf-month-9",
    "pdf-month-10",
    "pdf-month-11",
    "pdf-month-12",
];

/// `18 Desember 2026`.
pub fn long_date(tr: &Tr, d: Date) -> String {
    format!(
        "{} {} {}",
        d.day(),
        tr.t(MONTHS[usize::from(u8::from(d.month())) - 1]),
        d.year()
    )
}

/// Age at a date as printed (SR-05): `28 Thn.`, under one year in months.
pub fn age_text(tr: &Tr, dob: Date, on: Date) -> String {
    let (y, m) = age_at(dob, on);
    if y >= 1 {
        tr.t1("age-years", "n", &y.to_string())
    } else {
        tr.t1("age-months", "n", &m.to_string())
    }
}

/// SHA-256 of a JSON value (object keys are sorted, so equal values hash equally).
pub fn hash_json(v: &Value) -> String {
    hex(&Sha256::digest(v.to_string().as_bytes()))
}

// --- Snapshot parts -----------------------------------------------------------------------------

#[derive(Serialize)]
struct Letterhead {
    dentist_name: String,
    sip: String,
    show_office: bool,
    office_name: String,
    office_address: String,
    office_city: String,
    office_phone: String,
    practice_address: String,
    practice_city: String,
    practice_phone: String,
    email: String,
}

async fn letterhead(conn: &mut PgConnection) -> anyhow::Result<(Letterhead, Option<String>)> {
    let s = crate::settings::get(conn).await?.form;
    let logo = crate::settings::logo(conn).await?.map(|(k, _)| k);
    Ok((
        Letterhead {
            dentist_name: s.dentist_name,
            sip: s.sip_number,
            show_office: s.show_office_block.is_some(),
            office_name: s.office_name,
            office_address: s.office_address,
            office_city: s.office_city,
            office_phone: s.office_phone,
            practice_address: s.practice_address,
            practice_city: s.practice_city,
            practice_phone: s.practice_mobile_phone,
            email: s.email,
        },
        logo,
    ))
}

/// Printed labels: every `pdf-*` message, keyed without the `pdf` prefix and with `_`
/// for `-`.
fn labels(tr: &Tr) -> serde_json::Map<String, Value> {
    content::LABELS
        .iter()
        .map(|id| {
            (
                id.split_once('-')
                    .map_or(*id, |(_, rest)| rest)
                    .replace('-', "_"),
                Value::String(tr.t(id)),
            )
        })
        .collect()
}

/// An address as printed: street, RT/RW, village up to province, postal code.
async fn join_address(
    conn: &mut PgConnection,
    street: Option<String>,
    rt: Option<String>,
    rw: Option<String>,
    village: Option<String>,
    postal: Option<String>,
) -> anyhow::Result<String> {
    let mut parts = vec![];
    if let Some(s) = street.filter(|s| !s.is_empty()) {
        parts.push(s);
    }
    let rt = rt.unwrap_or_default();
    let rw = rw.unwrap_or_default();
    if !rt.is_empty() || !rw.is_empty() {
        parts.push(format!("RT {rt}/RW {rw}"));
    }
    if let Some(code) = village {
        parts.extend(crate::patients::region_path(conn, &code).await?);
    }
    let mut address = parts.join(", ");
    if let Some(pc) = postal.filter(|s| !s.is_empty()) {
        address.push(' ');
        address.push_str(&pc);
    }
    Ok(address)
}

/// The patient's current address as printed on documents.
pub async fn patient_address(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<String> {
    let r = sqlx::query!(
        r#"SELECT v.addr_street, v.addr_rt, v.addr_rw, v.addr_village_code, v.addr_postal_code
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE p.id = $1"#,
        patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    join_address(
        conn,
        r.addr_street,
        r.addr_rt,
        r.addr_rw,
        r.addr_village_code,
        r.addr_postal_code,
    )
    .await
}

/// The patient as printed, at the issue date.
async fn patient_block(
    conn: &mut PgConnection,
    tr: &Tr,
    patient_id: i64,
    on: Date,
) -> anyhow::Result<Value> {
    let r = sqlx::query!(
        r#"SELECT p.patient_no, v.full_name, v.pronoun AS "pronoun: Pronoun",
                  v.sex AS "sex: crate::patients::identity::Sex", v.dob, v.dob_is_estimated,
                  v.occupation, v.addr_street, v.addr_rt, v.addr_rw, v.addr_village_code,
                  v.addr_postal_code
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE p.id = $1"#,
        patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let name = match r.pronoun {
        Some(p) => format!("{} {}", p.code(), r.full_name),
        None => r.full_name,
    };
    let address = join_address(
        conn,
        r.addr_street,
        r.addr_rt,
        r.addr_rw,
        r.addr_village_code,
        r.addr_postal_code,
    )
    .await?;
    Ok(json!({
        "no": r.patient_no,
        "name": name,
        "sex": r.sex.map(|s| tr.t(s.message_id())).unwrap_or_default(),
        "dob": r.dob.map(dmy).unwrap_or_default(),
        "age": r.dob.map(|d| age_text(tr, d, on)).unwrap_or_default(),
        "address": address,
        "occupation": r.occupation.unwrap_or_default(),
    }))
}

// --- Issue and render ---------------------------------------------------------------------------

/// A document about to be issued.
struct NewDoc {
    ty: DocType,
    patient_id: i64,
    visit_id: Option<i64>,
    revision_id: Option<i64>,
    invoice_id: Option<i64>,
    /// The type's own printed values (the hashed part).
    content: Value,
    /// Set for a nota (the invoice's number); otherwise taken from the sequence.
    number: Option<(String, i32, i32)>,
}

/// The next number of a document type in a year (D-035): the sequence row is locked
/// until the transaction ends, so numbers are gapless.
pub async fn next_number(conn: &mut PgConnection, ty: DocType, year: i32) -> anyhow::Result<i32> {
    Ok(sqlx::query_scalar!(
        r#"INSERT INTO document_sequence (type, year, last_seq) VALUES ($1, $2, 1)
           ON CONFLICT (type, year) DO UPDATE SET last_seq = document_sequence.last_seq + 1
           RETURNING last_seq"#,
        ty.code(),
        year
    )
    .fetch_one(conn)
    .await?)
}

/// `NOTA/2026/00042` → (2026, 42).
fn parse_number(n: &str) -> Option<(i32, i32)> {
    let mut it = n.split('/');
    let _prefix = it.next()?;
    let year = it.next()?.parse().ok()?;
    let seq = it.next()?.parse().ok()?;
    Some((year, seq))
}

async fn render_snapshot(
    files: &Files,
    ty: DocType,
    snapshot: &Value,
    void: bool,
) -> anyhow::Result<Vec<u8>> {
    let logo = match snapshot.get("logo_key").and_then(Value::as_str) {
        Some(k) => Some(files.get(k, Variant::Original).await?.to_vec()),
        None => None,
    };
    crate::pdf::render_async(ty.template().to_owned(), snapshot.clone(), logo, void).await
}

/// Builds the full snapshot, renders and stores the PDF, and inserts the row. Returns the
/// document id.
async fn issue(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    new: NewDoc,
    today: Date,
) -> anyhow::Result<i64> {
    // Documents print in Indonesian (D-003).
    let tr = Tr::new(Locale::Id);
    let number = match (new.number, new.ty.prefix()) {
        (Some(n), _) => Some(n),
        (None, Some(prefix)) => {
            let year = today.year();
            let seq = next_number(conn, new.ty, year).await?;
            Some((format!("{prefix}/{year:04}/{seq:05}"), year, seq))
        }
        (None, None) => None,
    };
    let (lh, logo_key) = letterhead(conn).await?;
    let place = if lh.practice_city.is_empty() {
        long_date(&tr, today)
    } else {
        format!("{}, {}", lh.practice_city, long_date(&tr, today))
    };
    let content_hash = hash_json(&new.content);
    let snapshot = json!({
        "type": new.ty.code(),
        // The PDF's title (D-091): the document's name, not its code.
        "doc_name": tr.t(new.ty.message_id()),
        "number": number.as_ref().map(|n| n.0.clone()),
        "date": dmy(today),
        "place_date": place,
        "lh": lh,
        "logo_key": logo_key,
        "t": labels(&tr),
        "patient": patient_block(conn, &tr, new.patient_id, today).await?,
        "c": new.content,
    });
    let pdf = render_snapshot(files, new.ty, &snapshot, false).await?;
    let key = files.put_original(pdf.into()).await?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO document (type, number, year, seq, patient_id, visit_id, revision_id,
                                 invoice_id, snapshot, content_hash, pdf_storage_key, issued_by)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id"#,
        new.ty as DocType,
        number.as_ref().map(|n| n.0.clone()),
        number.as_ref().map(|n| n.1),
        number.as_ref().map(|n| n.2),
        new.patient_id,
        new.visit_id,
        new.revision_id,
        new.invoice_id,
        snapshot,
        content_hash,
        key,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Create,
            id,
            new.patient_id,
            &[new.ty.code()],
        ),
    )
    .await?;
    Ok(id)
}

fn entry(
    actor: &User,
    client: &ClientInfo,
    action: AuditAction,
    id: i64,
    patient_id: i64,
    fields: &[&str],
) -> AuditEntry {
    let mut e = client
        .stamp(AuditEntry::new(action))
        .entity("document", Some(id));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e.changed_fields = Some(fields.iter().map(|f| (*f).to_owned()).collect());
    e
}

/// Returns the current document when its content is unchanged, else issues a new one
/// (voiding the earlier one, D-087).
async fn issue_or_reuse(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    new: NewDoc,
    today: Date,
) -> anyhow::Result<i64> {
    let visit_id = new.visit_id.unwrap_or_default();
    if let Some(cur) = current_for_visit(conn, visit_id, new.ty).await? {
        if cur.content_hash == hash_json(&new.content) {
            return Ok(cur.id);
        }
        void_auto(conn, actor, client, &cur).await?;
    }
    issue(conn, files, actor, client, new, today).await
}

async fn void_auto(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    doc: &Document,
) -> anyhow::Result<()> {
    sqlx::query!(
        r#"UPDATE document SET status = 'void', voided_at = now(), voided_by = $2,
               void_auto = true
           WHERE id = $1 AND status = 'issued'"#,
        doc.id,
        actor.id
    )
    .execute(&mut *conn)
    .await?;
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Void,
            doc.id,
            doc.patient_id,
            &["status"],
        )
        .reason("content changed after printing"),
    )
    .await?;
    Ok(())
}

// --- Per document type ------------------------------------------------------------------------

/// Prints the visit's *resep* (DOC-02): the stored copy when the prescription is
/// unchanged, else a new `RX` number.
pub async fn print_resep(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(c) = content::resep(conn, head.revision_id).await? else {
        return Ok(Outcome::Invalid("doc-error-no-prescription"));
    };
    let new = NewDoc {
        ty: DocType::Resep,
        patient_id: head.patient_id,
        visit_id: Some(head.id),
        revision_id: Some(head.revision_id),
        invoice_id: None,
        content: c,
        number: None,
    };
    Ok(Outcome::Done(
        issue_or_reuse(conn, files, actor, client, new, today).await?,
    ))
}

/// Prints the visit's consent form (DOC-04).
pub async fn print_consent(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(c) = content::consent(conn, head.revision_id).await? else {
        return Ok(Outcome::Invalid("doc-error-no-consent"));
    };
    let new = NewDoc {
        ty: DocType::Consent,
        patient_id: head.patient_id,
        visit_id: Some(head.id),
        revision_id: Some(head.revision_id),
        invoice_id: None,
        content: c,
        number: None,
    };
    Ok(Outcome::Done(
        issue_or_reuse(conn, files, actor, client, new, today).await?,
    ))
}

/// After the visit's prescription or consent changed: voids the printed document when
/// it no longer matches (D-087). Called by the editing functions.
pub async fn void_if_changed(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    ty: DocType,
) -> anyhow::Result<()> {
    let Some(cur) = current_for_visit(conn, head.id, ty).await? else {
        return Ok(());
    };
    let now = match ty {
        DocType::Resep => content::resep(conn, head.revision_id).await?,
        DocType::Consent => content::consent(conn, head.revision_id).await?,
        _ => return Ok(()),
    };
    if now.as_ref().map(hash_json) != Some(cur.content_hash.clone()) {
        void_auto(conn, actor, client, &cur).await?;
    }
    Ok(())
}

/// Prints the summary of a finalized revision (DOC-05); one stored copy per revision.
pub async fn print_summary(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    visit_id: i64,
    revision_id: i64,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(rev) = sqlx::query!(
        r#"SELECT v.patient_id, r.status AS "status: VisitStatus"
           FROM visit_revision r JOIN visit v ON v.id = r.visit_id
           WHERE r.id = $1 AND r.visit_id = $2"#,
        revision_id,
        visit_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(Outcome::NotFound);
    };
    if rev.status == VisitStatus::Draft {
        return Ok(Outcome::Invalid("doc-error-summary-draft"));
    }
    let existing = list(
        conn,
        &Filter {
            visit_id: Some(visit_id),
            ..Filter::default()
        },
    )
    .await?
    .into_iter()
    .find(|d| {
        d.doc_type == DocType::VisitSummary && d.revision_id == Some(revision_id) && d.is_current()
    });
    if let Some(d) = existing {
        return Ok(Outcome::Done(d.id));
    }
    let c = content::visit_summary(conn, visit_id, revision_id).await?;
    let new = NewDoc {
        ty: DocType::VisitSummary,
        patient_id: rev.patient_id,
        visit_id: Some(visit_id),
        revision_id: Some(revision_id),
        invoice_id: None,
        content: c,
        number: None,
    };
    Ok(Outcome::Done(
        issue(conn, files, actor, client, new, today).await?,
    ))
}

#[derive(Debug, Clone, Default)]
pub struct SickLeaveForm {
    pub purpose: String,
    /// `YYYY-MM-DD`; empty means the visit date.
    pub start_date: String,
    pub days: String,
}

/// Issues a *surat sakit* for a visit (DOC-03, D-059): always a new number.
pub async fn issue_sick_leave(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    f: &SickLeaveForm,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(purpose) = Purpose::parse(f.purpose.trim()) else {
        return Ok(Outcome::Invalid("sick-error-purpose"));
    };
    let days: i32 = match f.days.trim().parse() {
        Ok(d) if (1..=SICK_LEAVE_MAX_DAYS).contains(&d) => d,
        _ => return Ok(Outcome::Invalid("sick-error-days")),
    };
    let visit_date = head.visit_at.to_offset(crate::jobs::WIB).date();
    let start = match f.start_date.trim() {
        "" => visit_date,
        s => match crate::patients::identity::parse_iso_date(s) {
            Some(d) => d,
            None => return Ok(Outcome::Invalid("sick-error-start")),
        },
    };
    if start < visit_date || start > visit_date + time::Duration::days(SICK_LEAVE_MAX_START_OFFSET)
    {
        return Ok(Outcome::Invalid("sick-error-start"));
    }
    let end = start + time::Duration::days(i64::from(days) - 1);
    let tr = Tr::new(Locale::Id);
    let c = content::sick_leave(&tr, purpose, start, end, days);
    let new = NewDoc {
        ty: DocType::SuratSakit,
        patient_id: head.patient_id,
        visit_id: Some(head.id),
        revision_id: None,
        invoice_id: None,
        content: c,
        number: None,
    };
    let id = issue(conn, files, actor, client, new, today).await?;
    sqlx::query!(
        r#"INSERT INTO sick_leave (document_id, purpose, start_date, end_date, days)
           VALUES ($1, $2, $3, $4, $5)"#,
        id,
        purpose as Purpose,
        start,
        end,
        days
    )
    .execute(&mut *conn)
    .await?;
    Ok(Outcome::Done(id))
}

/// The nota's printed content for an invoice as it is now.
async fn nota_content(conn: &mut PgConnection, invoice_id: i64) -> anyhow::Result<Option<Value>> {
    let Some(inv) = billing::invoice(conn, invoice_id).await? else {
        return Ok(None);
    };
    Ok(Some(content::nota(conn, &inv).await?))
}

/// True when payments or anything else printed on the invoice's current nota changed
/// since it was printed.
pub async fn nota_is_stale(conn: &mut PgConnection, invoice_id: i64) -> anyhow::Result<bool> {
    let Some(cur) = current_nota(conn, invoice_id).await? else {
        return Ok(false);
    };
    Ok(nota_content(conn, invoice_id)
        .await?
        .as_ref()
        .map(hash_json)
        != Some(cur.content_hash))
}

/// Prints an issued invoice's *nota* (DOC-01). With `update`, a nota whose content
/// changed since it was printed is printed again under the same number; the earlier copy
/// is marked replaced (D-087). Without it, the current copy is returned as stored.
pub async fn print_nota(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    update: bool,
    today: Date,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let Some(inv) = billing::invoice(conn, invoice_id).await? else {
        return Ok(Outcome::NotFound);
    };
    if !inv.status.is_issued() {
        return Ok(Outcome::Invalid("doc-error-nota-status"));
    }
    let Some((year, seq)) = inv.number.as_deref().and_then(parse_number) else {
        return Ok(Outcome::Invalid("doc-error-nota-status"));
    };
    // One print at a time per invoice.
    sqlx::query!(
        "SELECT id FROM invoice WHERE id = $1 FOR UPDATE",
        invoice_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let c = content::nota(conn, &inv).await?;
    let cur = current_nota(conn, invoice_id).await?;
    if let Some(cur) = &cur
        && (!update || cur.content_hash == hash_json(&c))
    {
        return Ok(Outcome::Done(cur.id));
    }
    if let Some(cur) = &cur {
        sqlx::query!(
            "UPDATE document SET replaced_at = now() WHERE id = $1",
            cur.id
        )
        .execute(&mut *conn)
        .await?;
    }
    let new = NewDoc {
        ty: DocType::Nota,
        patient_id: inv.patient_id,
        visit_id: inv.visit_id,
        revision_id: None,
        invoice_id: Some(invoice_id),
        content: c,
        number: Some((inv.number.clone().unwrap_or_default(), year, seq)),
    };
    let id = issue(conn, files, actor, client, new, today).await?;
    if let Some(cur) = &cur {
        sqlx::query!(
            "UPDATE document SET replaced_by = $2 WHERE id = $1",
            cur.id,
            id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(Outcome::Done(id))
}

/// Voids every nota of an invoice that is being voided (D-087); called by
/// [`billing::void_invoice`].
pub async fn void_for_invoice(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    invoice_id: i64,
    reason: &str,
) -> anyhow::Result<()> {
    let docs = list(
        conn,
        &Filter {
            invoice_id: Some(invoice_id),
            ..Filter::default()
        },
    )
    .await?;
    for d in docs.iter().filter(|d| !d.is_void()) {
        sqlx::query!(
            r#"UPDATE document SET status = 'void', voided_at = now(), voided_by = $2,
                   void_reason = $3
               WHERE id = $1"#,
            d.id,
            actor.id,
            reason
        )
        .execute(&mut *conn)
        .await?;
        audit::record(
            conn,
            &entry(
                actor,
                client,
                AuditAction::Void,
                d.id,
                d.patient_id,
                &["status"],
            ),
        )
        .await?;
    }
    Ok(())
}

/// Admin voids a document with a reason (DOC-11, SR-12). A nota is voided with its
/// invoice instead.
pub async fn void(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    id: i64,
    reason: &str,
) -> anyhow::Result<Outcome> {
    if !actor.is_admin() {
        return Ok(Outcome::NotFound);
    }
    let n = reason.trim().chars().count();
    if n == 0 {
        return Ok(Outcome::Invalid("doc-error-reason"));
    }
    if n > MAX_REASON {
        return Ok(Outcome::Invalid("visit-error-too-long"));
    }
    let Some(d) = get(conn, id).await? else {
        return Ok(Outcome::NotFound);
    };
    if d.doc_type == DocType::Nota {
        return Ok(Outcome::Invalid("doc-error-void-nota"));
    }
    let changed = sqlx::query!(
        r#"UPDATE document SET status = 'void', voided_at = now(), voided_by = $2,
               void_reason = $3
           WHERE id = $1 AND status = 'issued'"#,
        id,
        actor.id,
        reason.trim()
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if changed == 0 {
        return Ok(Outcome::Invalid("doc-error-already-void"));
    }
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Void,
            id,
            d.patient_id,
            &["status"],
        ),
    )
    .await?;
    Ok(Outcome::Done(id))
}

/// A stored PDF to send: the original, or for a void document with `void_copy` the copy
/// marked "BATAL" (rendered from the snapshot the first time). Writes a `print` audit
/// entry (criterion M5-11).
pub async fn pdf(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    id: i64,
    void_copy: bool,
) -> anyhow::Result<Option<(Vec<u8>, String)>> {
    if !actor.is_admin() {
        return Ok(None);
    }
    let Some(d) = get(conn, id).await? else {
        return Ok(None);
    };
    let bytes = if void_copy {
        if !d.is_void() {
            return Ok(None);
        }
        match &d.void_pdf_storage_key {
            Some(k) => files.get(k, Variant::Original).await?.to_vec(),
            None => {
                let pdf = render_snapshot(files, d.doc_type, &d.snapshot, true).await?;
                let key = files.put_original(pdf.clone().into()).await?;
                sqlx::query!(
                    r#"UPDATE document SET void_pdf_storage_key = $2
                       WHERE id = $1 AND void_pdf_storage_key IS NULL"#,
                    id,
                    key
                )
                .execute(&mut *conn)
                .await?;
                pdf
            }
        }
    } else {
        files
            .get(&d.pdf_storage_key, Variant::Original)
            .await?
            .to_vec()
    };
    let field = if void_copy { "void_copy" } else { "original" };
    audit::record(
        conn,
        &entry(
            actor,
            client,
            AuditAction::Print,
            id,
            d.patient_id,
            &[field],
        ),
    )
    .await?;
    Ok(Some((bytes, d.file_name(void_copy))))
}

#[cfg(test)]
mod tests {
    //! Layout checks on synthetic snapshots with worst-case values (criteria M5-1, 6, 10).
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::pdf;

    fn long(word: &str, n: usize) -> String {
        vec![word; n].join(" ")
    }

    fn snapshot(ty: DocType, c: Value, logo: bool) -> Value {
        let tr = Tr::new(Locale::Id);
        let lh = Letterhead {
            dentist_name: "drg. Ayu Lestari Kusumaningrum Wicaksono".into(),
            sip: "503/0123/SIP-DRG/35.07.303/2021".into(),
            show_office: true,
            office_name: "UPT Puskesmas Contoh Kecamatan Sukamaju Kabupaten Uji".into(),
            office_address: long("Jl. Raya Contoh Panjang Sekali", 4),
            office_city: "Kabupaten Uji".into(),
            office_phone: "(0341) 555-0101".into(),
            practice_address: long("Jl. Melati Nomor 12 Perumahan Contoh", 4),
            practice_city: "Kota Uji".into(),
            practice_phone: "0812-0000-0000".into(),
            email: "praktik.drg.contoh@example.invalid".into(),
        };
        json!({
            "type": ty.code(),
            "number": ty.prefix().map(|p| format!("{p}/2026/00001")),
            "date": "18-12-2026",
            "place_date": "Kota Uji, 18 Desember 2026",
            "lh": lh,
            "logo_key": if logo { Some("x") } else { None },
            "t": labels(&tr),
            "patient": {
                "no": "P_12345",
                "name": format!("Sdr. {}", long("Budiman", 12)),
                "sex": "Laki-laki",
                "dob": "14-03-1998",
                "age": "28 Thn.",
                "address": format!("{} {}", long("Jl. Contoh Alamat Panjang", 8), "X".repeat(80)),
                "occupation": "Mahasiswa",
            },
            "c": c,
        })
    }

    fn tiny_png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(vec![]);
        image::RgbImage::from_pixel(40, 20, image::Rgb([20, 80, 160]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn check(ty: DocType, c: Value) -> usize {
        let mut pages = 0;
        for (logo, void) in [(false, false), (true, true)] {
            let png = tiny_png();
            let s = snapshot(ty, c.clone(), logo);
            let doc = pdf::layout(&pdf::Input {
                template: ty.template(),
                snapshot: &s,
                logo: logo.then_some(png.as_slice()),
                void,
            })
            .unwrap();
            let pdf::LayoutReport { sizes, outside } = pdf::check_layout(&doc);
            for (w, h) in &sizes {
                assert!((w - pdf::A4_WIDTH_PT).abs() < 0.5, "{ty:?} width {w}");
                assert!((h - pdf::A4_HEIGHT_PT).abs() < 0.5, "{ty:?} height {h}");
            }
            // The rotated "BATAL" mark is decoration over the page, not text content.
            let outside: Vec<_> = outside.into_iter().filter(|(_, t)| t != "BATAL").collect();
            assert!(
                outside.is_empty(),
                "{ty:?}: text outside the printable area: {outside:?}"
            );
            pages = sizes.len();
        }
        pages
    }

    fn rx_lines(n: usize) -> Value {
        let lines: Vec<Value> = (1..=n)
            .map(|i| {
                json!({
                    "drug": format!("Obat Nomor {i} Asam mefenamat tab 500 mg"),
                    "qty": roman(15),
                    "signa": "S 3 dd I p.c. setelah makan",
                })
            })
            .collect();
        json!({ "lines": lines, "in_house": true })
    }

    #[test]
    fn every_document_is_a4_and_keeps_text_inside_the_printable_area() {
        let nota = json!({
            "lines": (1..=12).map(|i| json!({
                "no": i, "description": format!("{} 46", long("Tumpatan komposit kelas II", 3)),
                "qty": 1, "unit_price": "Rp 1.000.000.000", "total": "Rp 1.000.000.000",
                "bpjs": i % 3 == 0,
            })).collect::<Vec<_>>(),
            "subtotal": "Rp 8.000.000.000",
            "discount": { "label": "12,5 %", "amount": "Rp 1.000.000.000" },
            "total": "Rp 7.000.000.000",
            "payments": [{ "date": "18-12-2026", "method": "QRIS", "amount": "Rp 500.000" }],
            "due": "Rp 6.999.500.000",
            "aftercare": [long("Jangan makan selama satu jam setelah penambalan.", 10)],
            "tips": long("Sikat gigi dua kali sehari.", 10),
        });
        check(DocType::Nota, nota);
        check(DocType::Resep, rx_lines(3));
        let tr = Tr::new(Locale::Id);
        let d = Date::from_calendar_date(2026, time::Month::December, 10).unwrap();
        check(
            DocType::SuratSakit,
            content::sick_leave(&tr, Purpose::School, d, d, 1),
        );
        let items: Vec<Value> = (1..=14)
            .map(|i| json!({ "label": format!("Item {i}"), "content": long("Penjelasan isi informasi", 8), "given": i % 2 == 0 }))
            .collect();
        check(
            DocType::Consent,
            json!({
                "procedure": long("Pencabutan gigi 48 impaksi dengan odontektomi", 4),
                "items": items,
                "signer": { "name": "Tn. Ahmad Contoh", "age": "45", "address": long("Jl. Contoh", 10), "relationship": "Ayah" },
                "bpjs_not_covered": "Tindakan estetik tidak ditanggung",
                "witnesses": ["Sari", "Budi"],
            }),
        );
        check(
            DocType::VisitSummary,
            json!({
                "visit_no": 12001, "visit_date": "18-12-2026", "revision_no": 2, "insurance": "BPJS",
                "allergies": long("Amoksisilin", 6),
                "sections": (1..=6).map(|i| json!({
                    "title": format!("Bagian {i}"),
                    "rows": (1..=6).map(|j| json!({ "label": format!("Label {j}"), "value": long("Nilai pemeriksaan", 12) })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "attachments": ["Foto rontgen periapikal 18-12-2026"],
            }),
        );
        // A summary stored before the allergy line still lays out (void copy, reprint).
        check(
            DocType::VisitSummary,
            json!({
                "visit_no": 12001, "visit_date": "18 Desember 2026", "revision_no": 1, "insurance": "UMUM",
                "sections": [], "attachments": [],
            }),
        );
    }

    #[test]
    fn a_long_prescription_continues_on_page_two() {
        assert_eq!(check(DocType::Resep, rx_lines(3)), 1);
        let s = snapshot(DocType::Resep, rx_lines(20), false);
        let doc = pdf::layout(&pdf::Input {
            template: "resep",
            snapshot: &s,
            logo: None,
            void: false,
        })
        .unwrap();
        let pages = pdf::texts(&doc);
        assert_eq!(pages.len(), 2, "20 lines take two pages");
        let all: Vec<String> = pages.iter().flatten().cloned().collect();
        for i in 1..=20 {
            let n = all
                .iter()
                .filter(|t| t.contains(&format!("Obat Nomor {i} ")))
                .count();
            assert_eq!(n, 1, "line {i} printed once");
        }
        assert!(pages[1].iter().any(|t| t.contains("Obat Nomor 20 ")));
        assert!(
            pages[1].iter().any(|t| t.contains("RX/2026/00001")),
            "page 2 header"
        );
        assert!(all.iter().any(|t| t.contains("XV")));
    }

    #[test]
    fn the_layout_check_catches_text_off_the_page() {
        // The patient number is printed as is (no wrapping helper): an absurd value runs
        // off the page, and the check must see it.
        let mut s = snapshot(DocType::Resep, rx_lines(1), false);
        s["patient"]["no"] = Value::String("X".repeat(400));
        let doc = pdf::layout(&pdf::Input {
            template: "resep",
            snapshot: &s,
            logo: None,
            void: false,
        })
        .unwrap();
        let outside = pdf::check_layout(&doc).outside;
        assert!(
            outside.iter().any(|(_, t)| t.contains("XXXX")),
            "{outside:?}"
        );
    }

    /// Writes sample PDFs for a visual check: `DENTALICORD_PDF_SAMPLES=dir cargo test`.
    #[test]
    fn write_samples_when_asked() {
        let Ok(dir) = std::env::var("DENTALICORD_PDF_SAMPLES") else {
            return;
        };
        let png = tiny_png();
        for (name, ty, c, void) in [
            ("resep", DocType::Resep, rx_lines(20), false),
            ("resep-void", DocType::Resep, rx_lines(2), true),
        ] {
            let s = snapshot(ty, c, true);
            let pdf = pdf::render(&pdf::Input {
                template: ty.template(),
                snapshot: &s,
                logo: Some(&png),
                void,
            })
            .unwrap();
            std::fs::write(format!("{dir}/{name}.pdf"), pdf).unwrap();
        }
    }

    #[test]
    fn rendering_is_deterministic() {
        let s = snapshot(DocType::Resep, rx_lines(2), false);
        let input = pdf::Input {
            template: "resep",
            snapshot: &s,
            logo: None,
            void: false,
        };
        assert_eq!(pdf::render(&input).unwrap(), pdf::render(&input).unwrap());
    }
}
