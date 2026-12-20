//! The content part of each document's snapshot: the type's own printed values, already
//! formatted in Indonesian (D-003). The content is what `content_hash` covers.

use serde_json::{Value, json};
use sqlx::PgConnection;
use time::Date;

use super::{Purpose, dmy};
use crate::billing::{self, Coverage, DiscountType, Invoice};
use crate::i18n::{Locale, Tr};
use crate::money;
use crate::visits::prescription::DosageForm;
use crate::visits::{self, consent, prescription, procedures};

/// Every label a template prints (`pdf-*` messages).
pub const LABELS: &[&str] = &[
    "pdf-sip",
    "pdf-office",
    "pdf-practice",
    "pdf-phone",
    "pdf-mobile",
    "pdf-email",
    "pdf-void",
    "pdf-page",
    "pdf-number",
    "pdf-date",
    "pdf-patient-no",
    "pdf-patient-name",
    "pdf-name",
    "pdf-dob",
    "pdf-age",
    "pdf-address",
    "pdf-occupation",
    "pdf-sex",
    "pdf-nota-title",
    "pdf-nota-number",
    "pdf-line-no",
    "pdf-line-description",
    "pdf-line-qty",
    "pdf-line-price",
    "pdf-line-amount",
    "pdf-bpjs-covered",
    "pdf-subtotal",
    "pdf-discount",
    "pdf-total",
    "pdf-payment",
    "pdf-balance-due",
    "pdf-aftercare",
    "pdf-tips",
    "pdf-closing",
    "pdf-rx-pro",
    "pdf-rx-qty",
    "pdf-rx-in-house",
    "pdf-rx-no-substitution",
    "pdf-sick-title",
    "pdf-sick-intro",
    "pdf-sick-duration",
    "pdf-sick-start",
    "pdf-sick-end",
    "pdf-sick-closing",
    "pdf-consent-title",
    "pdf-consent-part1",
    "pdf-consent-dentist",
    "pdf-consent-informant",
    "pdf-consent-recipient",
    "pdf-consent-col-item",
    "pdf-consent-col-content",
    "pdf-consent-col-tick",
    "pdf-consent-informed",
    "pdf-consent-received",
    "pdf-consent-part2",
    "pdf-consent-undersigned",
    "pdf-consent-relationship",
    "pdf-consent-declare",
    "pdf-consent-agree",
    "pdf-consent-refuse",
    "pdf-consent-procedure",
    "pdf-consent-patient",
    "pdf-consent-not-covered",
    "pdf-consent-statement",
    "pdf-consent-signer",
    "pdf-consent-dentist-sign",
    "pdf-consent-witness",
    "pdf-summary-title",
    "pdf-summary-visit-date",
    "pdf-summary-visit-no",
    "pdf-summary-revision",
    "pdf-summary-insurance",
    "pdf-summary-attachments",
    "pdf-summary-allergies",
];

/// Roman numerals for prescription quantities (SR-15): 15 → `XV`. 1–3999.
pub fn roman(n: u32) -> String {
    const TABLE: [(u32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut n = n.min(3999);
    let mut out = String::new();
    for (v, s) in TABLE {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    out
}

fn rp(v: i64) -> String {
    money::format(v, Locale::Id)
}

/// The *nota* (DOC-01; D-021, D-023, SR-10, SR-24).
pub async fn nota(conn: &mut PgConnection, inv: &Invoice) -> anyhow::Result<Value> {
    let tr = Tr::new(Locale::Id);
    let lines: Vec<Value> = billing::lines(conn, inv.id)
        .await?
        .into_iter()
        .map(|l| {
            json!({
                "no": l.line_no,
                "description": l.description,
                "qty": l.quantity,
                "unit_price": rp(l.unit_price),
                "total": rp(l.line_total),
                "bpjs": l.coverage == Coverage::Bpjs,
            })
        })
        .collect();
    let discount = match inv.discount_type {
        DiscountType::None => Value::Null,
        DiscountType::Percent => json!({
            "label": format!("{} %", money::percent_text(inv.discount_value)),
            "amount": rp(inv.discount_amount),
        }),
        DiscountType::Amount => json!({ "label": "", "amount": rp(inv.discount_amount) }),
    };
    let payments: Vec<Value> = billing::allocations(conn, inv.id)
        .await?
        .into_iter()
        .filter(|a| !a.voided && !a.payment_voided)
        .map(|a| {
            let method = if a.from_deposit {
                tr.t("pdf-paid-deposit")
            } else {
                tr.t(a.method.message_id())
            };
            json!({ "date": dmy(a.paid_on), "method": method, "amount": rp(a.amount) })
        })
        .collect();
    // Aftercare of the visit's procedures (D-021), each text once.
    let mut aftercare: Vec<String> = vec![];
    if let Some(visit_id) = inv.visit_id
        && let Some(head) = visits::head(conn, visit_id).await?
    {
        for p in procedures::list(conn, head.revision_id).await? {
            if let Some(a) = p.aftercare.map(|a| a.trim().to_owned())
                && !a.is_empty()
                && !aftercare.contains(&a)
            {
                aftercare.push(a);
            }
        }
    }
    Ok(json!({
        "lines": lines,
        "subtotal": rp(inv.subtotal),
        "discount": discount,
        "total": rp(inv.total),
        "payments": payments,
        "due": rp(inv.due()),
        "aftercare": aftercare,
        "tips": inv.tips.clone().unwrap_or_default(),
    }))
}

/// How a prescription writes the dosage form: `tab`, `caps`, `syr` (D-087).
fn form_abbreviation(f: DosageForm) -> &'static str {
    match f {
        DosageForm::Tablet => "pdf-form-tablet",
        DosageForm::Capsule => "pdf-form-capsule",
        DosageForm::Syrup => "pdf-form-syrup",
        DosageForm::Mouthwash => "pdf-form-mouthwash",
        DosageForm::Paste => "pdf-form-paste",
        DosageForm::Spray => "pdf-form-spray",
        DosageForm::Drops => "pdf-form-drops",
        DosageForm::Ointment => "pdf-form-ointment",
        DosageForm::Other => "pdf-form-other",
    }
}

/// The *resep* (DOC-02; D-022, D-085, SR-15); `None` without lines.
pub async fn resep(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Option<Value>> {
    let tr = Tr::new(Locale::Id);
    let rx = prescription::load(conn, revision_id).await?;
    if rx.lines.is_empty() {
        return Ok(None);
    }
    let lines: Vec<Value> = rx_lines(&tr, &rx)
        .into_iter()
        .map(|(drug, qty, signa)| json!({ "drug": drug, "qty": qty, "signa": signa }))
        .collect();
    Ok(Some(json!({
        "lines": lines,
        "in_house": rx.dispensing == Some(prescription::Dispensing::InHouse),
    })))
}

/// Each line as printed on the resep: (drug, quantity, signa).
fn rx_lines(tr: &Tr, rx: &prescription::Prescription) -> Vec<(String, String, String)> {
    rx.lines
        .iter()
        .map(|l| {
            let form = tr.t(form_abbreviation(l.dosage_form));
            // As the dentist writes it: `Asam mefenamat tab 500 mg` (D-022).
            let drug = [l.drug_name.trim(), form.trim(), l.strength.trim()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let qty = match l.quantity_unit.as_deref().map(str::trim) {
                Some(u) if !u.is_empty() => {
                    format!("{u} {}", roman(u32::try_from(l.quantity).unwrap_or(0)))
                }
                _ => roman(u32::try_from(l.quantity).unwrap_or(0)),
            };
            // Signa is printed as typed (D-022), after the `S` marker unless typed with it.
            let signa = l.signa.trim();
            let signa = if signa == "S" || signa.starts_with("S ") {
                signa.to_owned()
            } else {
                format!("S {signa}")
            };
            (drug, qty, signa)
        })
        .collect()
}

/// The consent form (DOC-04; D-019, D-081); `None` without a consent.
pub async fn consent(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Option<Value>> {
    let tr = Tr::new(Locale::Id);
    let Some(c) = consent::load(conn, revision_id).await? else {
        return Ok(None);
    };
    let items: Vec<Value> = c
        .items
        .iter()
        .map(|i| {
            json!({
                "label": tr.t(consent::item_message_id(&i.item)),
                "content": i.content,
                "given": i.given,
            })
        })
        .collect();
    let witnesses: Vec<String> = c
        .witness_names
        .unwrap_or_default()
        .split([',', ';', '\n'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    Ok(Some(json!({
        "procedure": c.procedure_text,
        "items": items,
        "signer": {
            "name": c.signer_name,
            "age": c.signer_age,
            "address": c.signer_address,
            "relationship": c.signer_relationship,
        },
        "bpjs_not_covered": c.bpjs_not_covered.then(|| c.bpjs_not_covered_reason.unwrap_or_default()),
        "witnesses": witnesses,
    })))
}

/// The *surat sakit* (DOC-03, D-059): dates inclusive.
pub fn sick_leave(tr: &Tr, purpose: Purpose, start: Date, end: Date, days: i32) -> Value {
    let wording = match purpose {
        Purpose::Work => tr.t("pdf-sick-work"),
        Purpose::School => tr.t("pdf-sick-school"),
    };
    json!({
        "purpose": match purpose { Purpose::Work => "work", Purpose::School => "school" },
        "wording": wording,
        "days": days,
        "days_text": tr.t1("pdf-sick-days", "n", &days.to_string()),
        "start": dmy(start),
        "end": dmy(end),
    })
}

/// The visit summary (DOC-05; Permenkes 24/2022 Pasal 26(6)): the revision's clinical
/// content by section, without the consent form (printed on its own).
pub async fn visit_summary(
    conn: &mut PgConnection,
    visit_id: i64,
    revision_id: i64,
) -> anyhow::Result<Value> {
    let tr = Tr::new(Locale::Id);
    let v = sqlx::query!(
        r#"SELECT v.visit_no, v.visit_at, v.patient_id,
                  v.insurance_status AS "insurance: crate::patients::identity::Insurance",
                  r.revision_no
           FROM visit v JOIN visit_revision r ON r.visit_id = v.id
           WHERE v.id = $1 AND r.id = $2"#,
        visit_id,
        revision_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut sections: Vec<Value> = vec![];
    let mut push = |title: &str, rows: Vec<(String, String)>| {
        let rows: Vec<Value> = rows
            .into_iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(label, value)| json!({ "label": label, "value": value }))
            .collect();
        if !rows.is_empty() {
            sections.push(json!({ "title": title, "rows": rows }));
        }
    };

    let a = visits::anamnesis(conn, revision_id).await?;
    push(
        &tr.t("visit-step-anamnesis"),
        vec![
            (tr.t("ana-complaint"), a.complaint),
            (tr.t("ana-since-when"), a.since_when),
            (tr.t("ana-cause"), a.cause),
            (tr.t("ana-frequency"), a.frequency),
            (tr.t("ana-systemic"), a.systemic_disease_history),
            (
                tr.t("ana-complaint-status"),
                a.complaint_status
                    .map(|c| {
                        tr.t(match c {
                            visits::ComplaintStatus::New => "ana-status-new",
                            visits::ComplaintStatus::Old => "ana-status-old",
                        })
                    })
                    .unwrap_or_default(),
            ),
            (
                tr.t("ana-teeth"),
                a.teeth
                    .iter()
                    .map(i16::to_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
        ],
    );

    let e = visits::extraoral(conn, revision_id).await?;
    push(
        &tr.t("visit-step-extraoral"),
        vec![
            (tr.t("exo-facial-asymmetry"), e.facial_asymmetry),
            (tr.t("exo-facial-swelling"), e.facial_swelling),
            (tr.t("exo-skin-colour"), e.skin_colour),
            (tr.t("exo-temperature"), e.temperature),
            (tr.t("exo-lymph-node-swelling"), e.lymph_node_swelling),
        ],
    );

    if let Some(i) = visits::intraoral(conn, revision_id).await? {
        push(
            &tr.t("visit-step-intraoral"),
            vec![
                (tr.t("ino-gingiva"), i.gingiva),
                (tr.t("ino-tongue"), i.tongue),
                (tr.t("ino-palate"), i.palate),
                (tr.t("ino-pharynx"), i.pharynx),
                (
                    tr.t("ino-last-scaling"),
                    i.last_scaling_date.map(dmy).unwrap_or_default(),
                ),
            ],
        );
    }

    let scores = visits::ohis::load(conn, revision_id).await?;
    let mut rows = vec![];
    for (i, (_, label)) in visits::ohis::INDEX.iter().enumerate() {
        if let (Some(d), Some(c)) = (scores.debris[i], scores.calculus[i]) {
            rows.push(((*label).to_owned(), format!("D {d} · C {c}")));
        }
    }
    if let Some(r) = scores.compute() {
        let h = |v| visits::ohis::hundredths_text(v, tr.locale);
        rows.push((tr.t("ohis-di"), h(r.di)));
        rows.push((tr.t("ohis-ci"), h(r.ci)));
        rows.push((
            tr.t("ohis-total"),
            format!("{} ({})", h(r.ohis), tr.t(r.category.message_id())),
        ));
    }
    push(&tr.t("ohis-title"), rows);

    push(
        &tr.t("odo-chart"),
        tooth_findings(conn, &tr, revision_id).await?,
    );

    let rows = visits::diagnoses::list(conn, revision_id)
        .await?
        .into_iter()
        .map(|d| {
            let label = tr.t(if d.is_primary {
                "pdf-summary-dx-primary"
            } else {
                "pdf-summary-dx-other"
            });
            let mut parts = vec![
                format!(
                    "{} {}",
                    d.code.clone().unwrap_or_default(),
                    d.label(Locale::Id)
                )
                .trim()
                .to_owned(),
            ];
            let teeth = visits::teeth::picks_text(&d.teeth);
            if !teeth.is_empty() {
                parts.push(tr.t1("pdf-summary-teeth", "teeth", &teeth));
            }
            parts.extend(d.note.clone());
            (label, parts.join(" · "))
        })
        .collect();
    push(&tr.t("visit-step-diagnoses"), rows);

    let mut rows = vec![];
    for p in procedures::list(conn, revision_id).await? {
        let mut parts = vec![
            format!(
                "{} {}",
                p.code.clone().unwrap_or_default(),
                p.code_label(Locale::Id)
            )
            .trim()
            .to_owned(),
        ];
        parts.extend(p.item_name.clone());
        let teeth = visits::teeth::picks_text(&p.teeth);
        if !teeth.is_empty() {
            parts.push(tr.t1("pdf-summary-teeth", "teeth", &teeth));
        }
        if p.quantity != 1 {
            parts.push(format!("×{}", p.quantity));
        }
        parts.extend(p.note.clone());
        rows.push((
            format!("{} {}", tr.t("proc-code"), p.seq),
            parts.join(" · "),
        ));
        rows.push((tr.t("proc-aftercare"), p.aftercare.unwrap_or_default()));
    }
    push(&tr.t("visit-step-procedures"), rows);

    let rx = prescription::load(conn, revision_id).await?;
    let mut rows: Vec<(String, String)> = rx_lines(&tr, &rx)
        .into_iter()
        .map(|l| {
            (
                "R/".to_owned(),
                format!("{} · {} {} · {}", l.0, tr.t("pdf-rx-qty"), l.1, l.2),
            )
        })
        .collect();
    if let Some(d) = rx.dispensing
        && !rows.is_empty()
    {
        rows.push((tr.t("rx-dispensing"), tr.t(d.message_id())));
    }
    push(&tr.t("visit-step-prescription"), rows);

    let p = visits::lifecycle::plan(conn, revision_id).await?;
    push(
        &tr.t("plan-title"),
        vec![
            (tr.t("plan-text"), p.next_visit_plan),
            (
                tr.t("plan-date"),
                p.next_visit_date.map(dmy).unwrap_or_default(),
            ),
        ],
    );

    let allergies = match crate::patients::allergies::alert(conn, v.patient_id).await? {
        crate::patients::allergies::Alert::Allergies(list) => list.join(", "),
        crate::patients::allergies::Alert::NoneKnown => tr.t("allergy-none-known"),
        crate::patients::allergies::Alert::Unknown => tr.t("allergy-unknown"),
        crate::patients::allergies::Alert::NotAsked => tr.t("allergy-not-asked"),
    };
    let attachments: Vec<String> =
        crate::attachments::list(conn, v.patient_id, Some(visit_id), false)
            .await?
            .into_iter()
            .map(|a| {
                let date = a.taken_at.map(dmy).unwrap_or_default();
                format!("{} {date}", tr.t(a.kind.message_id()))
                    .trim()
                    .to_owned()
            })
            .collect();
    let visit_date = v.visit_at.to_offset(crate::jobs::WIB).date();
    Ok(json!({
        "visit_no": v.visit_no,
        "visit_date": dmy(visit_date),
        "revision_no": v.revision_no,
        "insurance": v.insurance.code(),
        "allergies": allergies,
        "sections": sections,
        "attachments": attachments,
    }))
}

/// One row per charted tooth: the codes by name, with surfaces and notes, then the
/// caries and calculus marks and the arrow.
async fn tooth_findings(
    conn: &mut PgConnection,
    tr: &Tr,
    revision_id: i64,
) -> anyhow::Result<Vec<(String, String)>> {
    let names: std::collections::HashMap<String, String> = visits::odontogram::codes(conn)
        .await?
        .into_iter()
        .map(|c| (c.code, c.label_id))
        .collect();
    let mut teeth: Vec<_> = visits::odontogram::states(conn, &[revision_id])
        .await?
        .into_iter()
        .map(|((_, t), st)| (t, st))
        .collect();
    teeth.sort_by_key(|(t, _)| *t);
    let mut rows = vec![];
    for (tooth, st) in teeth {
        let mut parts: Vec<String> = st
            .entries
            .iter()
            .map(|e| {
                let mut s = match names.get(&e.code) {
                    Some(n) => format!("{n} ({})", e.code),
                    None => e.code.clone(),
                };
                if let Some(sf) = &e.surfaces {
                    s.push_str(&format!(
                        ", {}",
                        tr.t1("pdf-summary-surfaces", "surfaces", sf)
                    ));
                }
                if let Some(n) = &e.note {
                    s.push_str(&format!(" \"{n}\""));
                }
                s
            })
            .collect();
        for (label, flag) in [
            ("odo-caries", st.has_caries),
            ("odo-calculus", st.has_calculus),
        ] {
            if flag == Some(true) {
                parts.push(tr.t(label));
            }
        }
        if let Some(a) = st.arrow {
            parts.push(tr.t(match a {
                visits::odontogram::Arrow::Left => "odo-arrow-left",
                visits::odontogram::Arrow::Right => "odo-arrow-right",
                visits::odontogram::Arrow::RotateLeft => "odo-arrow-rotate-left",
                visits::odontogram::Arrow::RotateRight => "odo-arrow-rotate-right",
            }));
        }
        if !parts.is_empty() {
            rows.push((format!("{} {tooth}", tr.t("odo-tooth")), parts.join("; ")));
        }
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roman_numerals() {
        let cases = [
            (1, "I"),
            (4, "IV"),
            (5, "V"),
            (9, "IX"),
            (10, "X"),
            (15, "XV"),
            (20, "XX"),
            (40, "XL"),
            (90, "XC"),
            (99, "XCIX"),
            (500, "D"),
            (999, "CMXCIX"),
        ];
        for (n, r) in cases {
            assert_eq!(roman(n), r, "{n}");
        }
    }
}
