//! Allergy list and alert (PAT-05, D-013). Recorded by Admin; the banner shows for
//! both roles. "No known allergies" is an explicit state, distinct from "not asked".

use anyhow::bail;
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "allergy_status", rename_all = "snake_case")]
pub enum AllergyStatus {
    /// Asked; the patient does not know.
    Unknown,
    NoneKnown,
    HasAllergies,
}

pub struct Allergy {
    pub id: i64,
    pub allergen: String,
    pub reaction: Option<String>,
    pub notes: Option<String>,
    pub created_at: OffsetDateTime,
}

/// What the header banner shows.
#[derive(Clone, PartialEq, Eq)]
pub enum Alert {
    /// Active allergies: the warning banner.
    Allergies(Vec<String>),
    NoneKnown,
    Unknown,
    NotAsked,
}

impl Alert {
    pub fn message_id(&self) -> &'static str {
        match self {
            Alert::Allergies(_) => "allergy-alert",
            Alert::NoneKnown => "allergy-none-known",
            Alert::Unknown => "allergy-unknown",
            Alert::NotAsked => "allergy-not-asked",
        }
    }

    pub fn is_alert(&self) -> bool {
        matches!(self, Alert::Allergies(_))
    }

    /// Never asked: blocks finalizing a visit (D-091).
    pub fn is_not_asked(&self) -> bool {
        matches!(self, Alert::NotAsked)
    }

    pub fn css(&self) -> &'static str {
        match self {
            Alert::Allergies(_) => "alert danger",
            Alert::NoneKnown => "alert ok",
            Alert::Unknown | Alert::NotAsked => "alert muted",
        }
    }

    pub fn allergens(&self) -> String {
        match self {
            Alert::Allergies(a) => a.join(", "),
            _ => String::new(),
        }
    }
}

pub async fn active(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<Vec<Allergy>> {
    Ok(sqlx::query_as!(
        Allergy,
        r#"SELECT id, allergen, reaction, notes, created_at FROM patient_allergy
           WHERE patient_id = $1 AND ended_at IS NULL ORDER BY id"#,
        patient_id
    )
    .fetch_all(conn)
    .await?)
}

pub async fn status(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<Option<AllergyStatus>> {
    Ok(sqlx::query_scalar!(
        r#"SELECT status AS "s: AllergyStatus" FROM patient_allergy_status
           WHERE patient_id = $1 ORDER BY id DESC LIMIT 1"#,
        patient_id
    )
    .fetch_optional(conn)
    .await?)
}

pub async fn alert(conn: &mut PgConnection, patient_id: i64) -> anyhow::Result<Alert> {
    let list = active(conn, patient_id).await?;
    if !list.is_empty() {
        return Ok(Alert::Allergies(
            list.into_iter().map(|a| a.allergen).collect(),
        ));
    }
    Ok(match status(conn, patient_id).await? {
        Some(AllergyStatus::NoneKnown) => Alert::NoneKnown,
        Some(AllergyStatus::Unknown) => Alert::Unknown,
        // `has_allergies` with every allergy ended: asked again next time.
        Some(AllergyStatus::HasAllergies) | None => Alert::NotAsked,
    })
}

fn entry(actor: &User, client: &ClientInfo, action: AuditAction, patient_id: i64) -> AuditEntry {
    let mut e = client.stamp(AuditEntry::new(action));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e
}

async fn set_status(
    conn: &mut PgConnection,
    actor: &User,
    patient_id: i64,
    s: AllergyStatus,
) -> anyhow::Result<()> {
    sqlx::query!(
        "INSERT INTO patient_allergy_status (patient_id, status, recorded_by) VALUES ($1, $2, $3)",
        patient_id,
        s as AllergyStatus,
        actor.id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Records "no known allergies" or "unknown". Refused while allergies are active.
pub async fn record_status(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    s: AllergyStatus,
) -> anyhow::Result<bool> {
    if !actor.is_admin() {
        bail!("only Admin records allergies");
    }
    if s == AllergyStatus::HasAllergies || !active(conn, patient_id).await?.is_empty() {
        return Ok(false);
    }
    set_status(conn, actor, patient_id, s).await?;
    let mut a = entry(actor, client, AuditAction::Update, patient_id)
        .entity("patient_allergy_status", None);
    a.changed_fields = Some(vec!["status".to_owned()]);
    audit::record(conn, &a).await?;
    Ok(true)
}

pub async fn add(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    allergen: &str,
    reaction: Option<&str>,
    notes: Option<&str>,
) -> anyhow::Result<i64> {
    if !actor.is_admin() {
        bail!("only Admin records allergies");
    }
    let id = sqlx::query_scalar!(
        r#"INSERT INTO patient_allergy (patient_id, allergen, reaction, notes, created_by)
           VALUES ($1, $2, $3, $4, $5) RETURNING id"#,
        patient_id,
        allergen,
        reaction,
        notes,
        actor.id
    )
    .fetch_one(&mut *conn)
    .await?;
    set_status(conn, actor, patient_id, AllergyStatus::HasAllergies).await?;
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Create, patient_id).entity("patient_allergy", Some(id)),
    )
    .await?;
    Ok(id)
}

/// Ends an allergy (recorded in error, or no longer applies); the row is kept.
pub async fn end(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    allergy_id: i64,
    reason: &str,
) -> anyhow::Result<bool> {
    if !actor.is_admin() {
        bail!("only Admin records allergies");
    }
    let n = sqlx::query!(
        r#"UPDATE patient_allergy SET ended_at = now(), ended_by = $3, ended_reason = $4
           WHERE id = $1 AND patient_id = $2 AND ended_at IS NULL"#,
        allergy_id,
        patient_id,
        actor.id,
        reason
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(false);
    }
    let mut a = entry(actor, client, AuditAction::Update, patient_id)
        .entity("patient_allergy", Some(allergy_id))
        .reason(reason);
    a.changed_fields = Some(vec!["ended_at".to_owned()]);
    audit::record(conn, &a).await?;
    Ok(true)
}
