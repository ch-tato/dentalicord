//! Step 3.7: prescription (MR-12; D-022, D-084, SR-16). One per revision, lines with drug,
//! strength, dosage form, quantity and signa; dispensing in-house or at a pharmacy.

use sqlx::PgConnection;

use super::VisitHead;
use super::diagnoses::Outcome;
use super::procedures::{audit_entry, touch};
use crate::audit::{self, AuditAction};
use crate::auth::{ClientInfo, User};

pub const MAX_LINES: i64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "dosage_form", rename_all = "snake_case")]
pub enum DosageForm {
    Tablet,
    Capsule,
    Syrup,
    Mouthwash,
    Paste,
    Spray,
    Drops,
    Ointment,
    Other,
}

impl DosageForm {
    pub const ALL: [DosageForm; 9] = [
        DosageForm::Tablet,
        DosageForm::Capsule,
        DosageForm::Syrup,
        DosageForm::Mouthwash,
        DosageForm::Paste,
        DosageForm::Spray,
        DosageForm::Drops,
        DosageForm::Ointment,
        DosageForm::Other,
    ];

    pub fn code(self) -> &'static str {
        match self {
            DosageForm::Tablet => "tablet",
            DosageForm::Capsule => "capsule",
            DosageForm::Syrup => "syrup",
            DosageForm::Mouthwash => "mouthwash",
            DosageForm::Paste => "paste",
            DosageForm::Spray => "spray",
            DosageForm::Drops => "drops",
            DosageForm::Ointment => "ointment",
            DosageForm::Other => "other",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.code() == s)
    }

    pub fn message_id(self) -> &'static str {
        match self {
            DosageForm::Tablet => "drug-form-tablet",
            DosageForm::Capsule => "drug-form-capsule",
            DosageForm::Syrup => "drug-form-syrup",
            DosageForm::Mouthwash => "drug-form-mouthwash",
            DosageForm::Paste => "drug-form-paste",
            DosageForm::Spray => "drug-form-spray",
            DosageForm::Drops => "drug-form-drops",
            DosageForm::Ointment => "drug-form-ointment",
            DosageForm::Other => "drug-form-other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "dispensing", rename_all = "snake_case")]
pub enum Dispensing {
    InHouse,
    Pharmacy,
}

impl Dispensing {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "in_house" => Some(Dispensing::InHouse),
            "pharmacy" => Some(Dispensing::Pharmacy),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Dispensing::InHouse => "in_house",
            Dispensing::Pharmacy => "pharmacy",
        }
    }

    pub fn message_id(self) -> &'static str {
        match self {
            Dispensing::InHouse => "rx-dispensing-in-house",
            Dispensing::Pharmacy => "rx-dispensing-pharmacy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: i64,
    pub line_no: i16,
    pub drug_id: Option<i64>,
    pub drug_name: String,
    pub strength: String,
    pub dosage_form: DosageForm,
    pub quantity: i32,
    pub quantity_unit: Option<String>,
    pub signa: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prescription {
    pub dispensing: Option<Dispensing>,
    pub lines: Vec<Line>,
}

pub async fn load(conn: &mut PgConnection, revision_id: i64) -> anyhow::Result<Prescription> {
    let dispensing = sqlx::query_scalar!(
        r#"SELECT dispensing AS "d: Dispensing" FROM prescription WHERE revision_id = $1"#,
        revision_id
    )
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    let lines = sqlx::query_as!(
        Line,
        r#"SELECT id, line_no, drug_id, drug_name, strength,
                  dosage_form AS "dosage_form: DosageForm", quantity, quantity_unit, signa
           FROM prescription_item WHERE revision_id = $1 ORDER BY line_no"#,
        revision_id
    )
    .fetch_all(conn)
    .await?;
    Ok(Prescription { dispensing, lines })
}

/// True when the drug name and an allergen contain one another, ignoring case (SR-16,
/// D-084): "Amoksisilin 500 mg" matches the allergen "amoksisilin".
pub fn matches_allergen(drug_name: &str, allergen: &str) -> bool {
    let d = drug_name.trim().to_lowercase();
    let a = allergen.trim().to_lowercase();
    if d.is_empty() || a.is_empty() {
        return false;
    }
    d.contains(&a) || a.contains(&d)
}

/// The active allergens a drug name matches.
pub fn allergy_hits<'a>(drug_name: &str, allergens: &'a [String]) -> Vec<&'a str> {
    allergens
        .iter()
        .filter(|a| matches_allergen(drug_name, a))
        .map(String::as_str)
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct NewLine {
    pub drug_id: Option<i64>,
    pub drug_name: String,
    pub strength: String,
    pub dosage_form: Option<DosageForm>,
    pub quantity: Option<i32>,
    pub quantity_unit: String,
    pub signa: String,
    /// Required when the prescription has no dispensing yet.
    pub dispensing: Option<Dispensing>,
}

/// Adds a line. A drug picked from the list fills the fields left empty.
pub async fn add_line(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    new: &NewLine,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let mut name = new.drug_name.trim().to_owned();
    let mut strength = new.strength.trim().to_owned();
    let mut form = new.dosage_form;
    let mut quantity = new.quantity;
    let mut signa = new.signa.trim().to_owned();
    if let Some(id) = new.drug_id {
        let Some(d) = sqlx::query!(
            r#"SELECT name, strength, dosage_form AS "form: DosageForm", default_signa,
                      default_quantity, is_active
               FROM drug WHERE id = $1"#,
            id
        )
        .fetch_optional(&mut *conn)
        .await?
        else {
            return Ok(Outcome::Invalid("rx-error-drug"));
        };
        if !d.is_active {
            return Ok(Outcome::Invalid("rx-error-drug"));
        }
        if name.is_empty() {
            name = d.name;
        }
        if strength.is_empty() {
            strength = d.strength;
        }
        form = form.or(Some(d.form));
        quantity = quantity.or(d.default_quantity);
        if signa.is_empty() {
            signa = d.default_signa.unwrap_or_default();
        }
    }
    if name.is_empty() || name.chars().count() > 200 {
        return Ok(Outcome::Invalid("rx-error-name"));
    }
    if strength.chars().count() > 100
        || new.quantity_unit.trim().chars().count() > 50
        || signa.chars().count() > 200
    {
        return Ok(Outcome::Invalid("visit-error-too-long"));
    }
    let Some(form) = form else {
        return Ok(Outcome::Invalid("rx-error-form"));
    };
    let Some(quantity) = quantity.filter(|q| (1..=999).contains(q)) else {
        return Ok(Outcome::Invalid("rx-error-quantity"));
    };
    if signa.is_empty() {
        return Ok(Outcome::Invalid("rx-error-signa"));
    }
    let current = load(conn, head.revision_id).await?;
    if current.lines.len() as i64 >= MAX_LINES {
        return Ok(Outcome::Invalid("rx-error-too-many"));
    }
    let dispensing = new.dispensing.or(current.dispensing);
    let Some(dispensing) = dispensing else {
        return Ok(Outcome::Invalid("rx-error-dispensing"));
    };
    let mut fields = vec!["prescription_item"];
    if current.dispensing != Some(dispensing) {
        sqlx::query!(
            r#"INSERT INTO prescription (revision_id, dispensing) VALUES ($1, $2)
               ON CONFLICT (revision_id) DO UPDATE SET dispensing = EXCLUDED.dispensing"#,
            head.revision_id,
            dispensing as Dispensing
        )
        .execute(&mut *conn)
        .await?;
        fields.push("dispensing");
    }
    let unit = Some(new.quantity_unit.trim()).filter(|u| !u.is_empty());
    let id = sqlx::query_scalar!(
        r#"INSERT INTO prescription_item (revision_id, line_no, drug_id, drug_name, strength,
                                          dosage_form, quantity, quantity_unit, signa)
           VALUES ($1, (SELECT coalesce(max(line_no), 0) + 1 FROM prescription_item
                        WHERE revision_id = $1), $2, $3, $4, $5, $6, $7, $8)
           RETURNING id"#,
        head.revision_id,
        new.drug_id,
        name,
        strength,
        form as DosageForm,
        quantity,
        unit,
        signa
    )
    .fetch_one(&mut *conn)
    .await?;
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Create,
            "prescription_item",
            id,
            &fields,
        ),
    )
    .await?;
    crate::documents::void_if_changed(conn, actor, client, head, crate::documents::DocType::Resep)
        .await?;
    Ok(Outcome::Done)
}

pub async fn remove_line(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    id: i64,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let n = sqlx::query!(
        "DELETE FROM prescription_item WHERE id = $1 AND revision_id = $2",
        id,
        head.revision_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(Outcome::NotFound);
    }
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Update,
            "prescription_item",
            id,
            &["deleted"],
        ),
    )
    .await?;
    crate::documents::void_if_changed(conn, actor, client, head, crate::documents::DocType::Resep)
        .await?;
    Ok(Outcome::Done)
}

pub async fn set_dispensing(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    head: &VisitHead,
    dispensing: Dispensing,
) -> anyhow::Result<Outcome> {
    if !head.is_draft() {
        return Ok(Outcome::Finalized);
    }
    let current = load(conn, head.revision_id).await?;
    if current.dispensing == Some(dispensing) {
        return Ok(Outcome::Done);
    }
    sqlx::query!(
        r#"INSERT INTO prescription (revision_id, dispensing) VALUES ($1, $2)
           ON CONFLICT (revision_id) DO UPDATE SET dispensing = EXCLUDED.dispensing"#,
        head.revision_id,
        dispensing as Dispensing
    )
    .execute(&mut *conn)
    .await?;
    touch(conn, head, actor).await?;
    audit::record(
        conn,
        &audit_entry(
            actor,
            client,
            head,
            AuditAction::Update,
            "prescription",
            head.revision_id,
            &["dispensing"],
        ),
    )
    .await?;
    crate::documents::void_if_changed(conn, actor, client, head, crate::documents::DocType::Resep)
        .await?;
    Ok(Outcome::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allergen_text_match_either_way() {
        let allergens = vec!["Amoksisilin".to_owned(), "lateks".to_owned()];
        assert_eq!(
            allergy_hits("amoksisilin 500 mg", &allergens),
            vec!["Amoksisilin"]
        );
        assert!(matches_allergen("Asam mefenamat", "asam mefenamat tablet"));
        assert!(allergy_hits("Asam mefenamat", &allergens).is_empty());
        assert!(!matches_allergen("", "x"));
    }
}
