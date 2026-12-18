//! Operational documents printed from the Operations page (OPS-06, D-042, D-088): the
//! access-rights SOP (Permenkes 24/2022 Pasal 30(2)), the backup SOP (Pasal 20(5)) and
//! the blank paper record form for outages. Indonesian (D-003), letterhead (D-034), not
//! numbered and not stored: each print renders the current settings. Printing is audited.

use serde_json::{Value, json};
use sqlx::PgConnection;

use super::{labels, letterhead, long_date};
use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::files::{Files, Variant};
use crate::i18n::{Locale, Tr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpDoc {
    AccessSop,
    BackupSop,
    PaperForm,
}

impl OpDoc {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "access-sop" => Some(Self::AccessSop),
            "backup-sop" => Some(Self::BackupSop),
            "paper-form" => Some(Self::PaperForm),
            _ => None,
        }
    }
    /// Audit entity type and file name stem.
    pub fn code(self) -> &'static str {
        match self {
            Self::AccessSop => "sop_access",
            Self::BackupSop => "sop_backup",
            Self::PaperForm => "paper_form",
        }
    }
    fn template(self) -> &'static str {
        match self {
            Self::AccessSop | Self::BackupSop => "sop",
            Self::PaperForm => "paper_form",
        }
    }
}

/// Access rights per data area (PRODUCT_SPEC §2), as (area, Admin, Assistant) message ids.
const ACCESS_MATRIX: &[(&str, &str, &str)] = &[
    ("sop-area-identity", "sop-right-icv", "sop-right-icv-late"),
    ("sop-area-allergy", "sop-right-icv", "sop-right-alert"),
    ("sop-area-clinical", "sop-right-icv", "sop-right-none"),
    ("sop-area-attachments", "sop-right-icv", "sop-right-none"),
    ("sop-area-billing", "sop-right-icv", "sop-right-none"),
    ("sop-area-queue", "sop-right-icv", "sop-right-icv"),
    ("sop-area-documents", "sop-right-print", "sop-right-none"),
    ("sop-area-admin", "sop-right-icv", "sop-right-none"),
];

const ACCESS_RULES: &[&str] = &[
    "sop-rule-personal",
    "sop-rule-password",
    "sop-rule-2fa",
    "sop-rule-session",
    "sop-rule-correction",
    "sop-rule-late",
    "sop-rule-audit",
    "sop-rule-leaver",
    "sop-rule-device",
];

fn section(heading: String, paras: Vec<String>, items: Vec<String>, table: Value) -> Value {
    json!({ "heading": heading, "paras": paras, "items": items, "table": table })
}

fn t(tr: &Tr, ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| tr.t(id)).collect()
}

async fn access_content(conn: &mut PgConnection, tr: &Tr) -> anyhow::Result<Value> {
    let users: Vec<(String, String, crate::auth::Role)> = sqlx::query_as(
        "SELECT display_name, username, role FROM app_user WHERE is_active ORDER BY role, username",
    )
    .fetch_all(&mut *conn)
    .await?;
    let matrix: Vec<Vec<String>> = ACCESS_MATRIX
        .iter()
        .map(|(a, ad, asst)| vec![tr.t(a), tr.t(ad), tr.t(asst)])
        .collect();
    let user_rows: Vec<Vec<String>> = users
        .into_iter()
        .map(|(name, username, role)| vec![name, username, tr.t(role.message_id())])
        .collect();
    Ok(json!({
        "title": tr.t("sop-access-title"),
        "sections": [
            section(tr.t("sop-purpose"), t(tr, &["sop-access-purpose"]), vec![], Value::Null),
            section(
                tr.t("sop-access-matrix"),
                t(tr, &["sop-access-matrix-intro"]),
                vec![],
                json!({
                    "header": t(tr, &["sop-col-area", "role-admin", "role-assistant"]),
                    "widths": [2, 2, 2],
                    "rows": matrix,
                }),
            ),
            section(
                tr.t("sop-access-users"),
                vec![],
                vec![],
                json!({
                    "header": t(tr, &["sop-col-name", "sop-col-username", "sop-col-role"]),
                    "widths": [3, 2, 1],
                    "rows": user_rows,
                }),
            ),
            section(tr.t("sop-rules"), vec![], t(tr, ACCESS_RULES), Value::Null),
        ],
    }))
}

async fn backup_content(conn: &mut PgConnection, tr: &Tr) -> anyhow::Result<Value> {
    let s = crate::settings::get(conn).await?.form;
    let blank = "______________________________";
    let provider = if s.backup_offsite_provider.is_empty() {
        blank.to_owned()
    } else {
        s.backup_offsite_provider
    };
    let holders = if s.key_holders.is_empty() {
        blank.to_owned()
    } else {
        s.key_holders
    };
    Ok(json!({
        "title": tr.t("bsop-title"),
        "sections": [
            section(tr.t("sop-purpose"), t(tr, &["bsop-purpose"]), vec![], Value::Null),
            section(tr.t("bsop-what"), t(tr, &["bsop-what-text"]), vec![], Value::Null),
            section(tr.t("bsop-when"), t(tr, &["bsop-when-text"]), vec![], Value::Null),
            section(
                tr.t("bsop-where"),
                vec![],
                vec![
                    tr.t1("bsop-where-offsite", "provider", &provider),
                    tr.t("bsop-where-local"),
                ],
                Value::Null,
            ),
            section(tr.t("bsop-security"), t(tr, &["bsop-security-text"]), vec![], Value::Null),
            section(tr.t("bsop-retention"), t(tr, &["bsop-retention-text"]), vec![], Value::Null),
            section(tr.t("bsop-monitoring"), t(tr, &["bsop-monitoring-text"]), vec![], Value::Null),
            section(
                tr.t("bsop-tests"),
                vec![],
                t(tr, &["bsop-test-monthly", "bsop-test-quarterly"]),
                Value::Null,
            ),
            section(
                tr.t("bsop-restore"),
                t(tr, &["bsop-restore-target"]),
                t(tr, &[
                    "bsop-restore-1",
                    "bsop-restore-2",
                    "bsop-restore-3",
                    "bsop-restore-4",
                    "bsop-restore-5",
                ]),
                Value::Null,
            ),
            section(
                tr.t("bsop-keys"),
                vec![tr.t1("bsop-keys-holders", "holders", &holders)],
                vec![],
                Value::Null,
            ),
        ],
    }))
}

fn paper_form_content(tr: &Tr) -> Value {
    let field_ids = [
        "form-visit-time",
        "form-patient-no",
        "form-name",
        "form-dob",
        "form-sex",
        "form-phone",
        "form-address",
        "form-insurance",
        "form-allergy",
    ];
    json!({
        "title": tr.t("form-title"),
        "note": tr.t("form-note"),
        "fields": t(tr, &field_ids),
        "sections": t(tr, &[
            "form-anamnesis",
            "form-extraoral",
            "form-intraoral",
        ]),
        "odontogram": tr.t("form-odontogram"),
        "diagnosis": tr.t("form-diagnosis"),
        "procedures": tr.t("form-procedures"),
        "prescription": tr.t("form-prescription"),
        "plan": tr.t("form-plan"),
        "dentist": tr.t("form-dentist"),
        "entered": tr.t("form-entered"),
    })
}

/// Renders one operational document with the current settings and audits the print.
/// Returns the PDF and its file name.
pub async fn print(
    conn: &mut PgConnection,
    files: &Files,
    actor: &User,
    client: &ClientInfo,
    doc: OpDoc,
) -> anyhow::Result<(Vec<u8>, String)> {
    anyhow::ensure!(actor.is_admin(), "only Admin prints operational documents");
    let tr = Tr::new(Locale::Id);
    let today = crate::patients::identity::today_wib();
    let (lh, logo_key) = letterhead(conn).await?;
    let place = if lh.practice_city.is_empty() {
        long_date(&tr, today)
    } else {
        format!("{}, {}", lh.practice_city, long_date(&tr, today))
    };
    let c = match doc {
        OpDoc::AccessSop => access_content(conn, &tr).await?,
        OpDoc::BackupSop => backup_content(conn, &tr).await?,
        OpDoc::PaperForm => paper_form_content(&tr),
    };
    let mut t = labels(&tr);
    t.insert("set_by".into(), Value::String(tr.t("sop-set-by")));
    let snapshot = json!({
        "type": doc.code(),
        "number": Value::Null,
        "date": super::dmy(today),
        "place_date": place,
        "lh": lh,
        "logo_key": logo_key,
        "t": t,
        "patient": {},
        "c": c,
    });
    let logo = match &logo_key {
        Some(k) => Some(files.get(k, Variant::Original).await?.to_vec()),
        None => None,
    };
    let pdf = crate::pdf::render_async(doc.template().to_owned(), snapshot, logo, false).await?;
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Print))
        .entity(doc.code(), None);
    e.user_id = Some(actor.id);
    audit::record(conn, &e).await?;
    Ok((pdf, format!("{}-{}.pdf", doc.code(), today)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    //! Layout checks (A4, inside the printable area) with long values.

    use super::*;
    use crate::pdf;

    fn snapshot(c: Value) -> Value {
        let tr = Tr::new(Locale::Id);
        let mut t = labels(&tr);
        t.insert("set_by".into(), Value::String(tr.t("sop-set-by")));
        json!({
            "type": "sop",
            "number": Value::Null,
            "date": "18-12-2026",
            "place_date": "Kota Uji, 18 Desember 2026",
            "lh": {
                "dentist_name": "drg. Ayu Lestari Kusumaningrum Wicaksono",
                "sip": "503/0123/SIP-DRG/35.07.303/2021",
                "show_office": true,
                "office_name": "UPT Puskesmas Contoh",
                "office_address": "Jl. Raya Contoh 1",
                "office_city": "Kabupaten Uji",
                "office_phone": "(0341) 555-0101",
                "practice_address": "Jl. Melati 12",
                "practice_city": "Kota Uji",
                "practice_phone": "0812-0000-0000",
                "email": "praktik@example.invalid",
            },
            "logo_key": Value::Null,
            "t": t,
            "patient": {},
            "c": c,
        })
    }

    fn check(template: &str, c: Value) -> Vec<Vec<String>> {
        let snap = snapshot(c);
        let doc = pdf::layout(&pdf::Input {
            template,
            snapshot: &snap,
            logo: None,
            void: false,
        })
        .unwrap();
        let r = pdf::check_layout(&doc);
        for (w, h) in &r.sizes {
            assert!((w - pdf::A4_WIDTH_PT).abs() < 0.5 && (h - pdf::A4_HEIGHT_PT).abs() < 0.5);
        }
        assert!(r.outside.is_empty(), "text outside: {:?}", r.outside);
        pdf::texts(&doc)
    }

    #[test]
    fn access_sop_lays_out_on_a4() {
        let tr = Tr::new(Locale::Id);
        let matrix: Vec<Vec<String>> = ACCESS_MATRIX
            .iter()
            .map(|(a, ad, asst)| vec![tr.t(a), tr.t(ad), tr.t(asst)])
            .collect();
        let users: Vec<Vec<String>> = (0..12)
            .map(|i| {
                vec![
                    format!("Pengguna Uji Dengan Nama Yang Cukup Panjang {i}"),
                    format!("pengguna.{i}"),
                    tr.t("role-assistant"),
                ]
            })
            .collect();
        let c = json!({
            "title": tr.t("sop-access-title"),
            "sections": [
                section(tr.t("sop-purpose"), t(&tr, &["sop-access-purpose"]), vec![], Value::Null),
                section(tr.t("sop-access-matrix"), vec![], vec![], json!({
                    "header": t(&tr, &["sop-col-area", "role-admin", "role-assistant"]),
                    "widths": [2, 2, 2], "rows": matrix })),
                section(tr.t("sop-access-users"), vec![], vec![], json!({
                    "header": t(&tr, &["sop-col-name", "sop-col-username", "sop-col-role"]),
                    "widths": [3, 2, 1], "rows": users })),
                section(tr.t("sop-rules"), vec![], t(&tr, ACCESS_RULES), Value::Null),
            ],
        });
        let texts = check("sop", c).concat().join(" ");
        assert!(texts.contains("pengguna.11"));
    }

    #[test]
    fn paper_form_is_one_a4_page() {
        let tr = Tr::new(Locale::Id);
        let snap = snapshot(paper_form_content(&tr));
        let doc = pdf::layout(&pdf::Input {
            template: "paper_form",
            snapshot: &snap,
            logo: None,
            void: false,
        })
        .unwrap();
        let r = pdf::check_layout(&doc);
        assert!(r.outside.is_empty(), "text outside: {:?}", r.outside);
        assert_eq!(r.sizes.len(), 1, "the paper form fits on one page");
        let texts = pdf::texts(&doc).concat().join(" ");
        // Every permanent and primary tooth number is printed.
        for q in [1, 2, 3, 4] {
            for n in 1..=8 {
                assert!(texts.contains(&format!("{q}{n}")));
            }
        }
        for n in 1..=5 {
            assert!(texts.contains(&format!("5{n}")) && texts.contains(&format!("8{n}")));
        }
    }
}
