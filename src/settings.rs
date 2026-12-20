//! Practice settings (SET-01, D-034): the letterhead fields, the next patient number and
//! the clinic logo (D-078).

use serde::Deserialize;
use sqlx::PgConnection;

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};

#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct SettingsForm {
    pub dentist_name: String,
    pub sip_number: String,
    pub str_number: String,
    pub bpjs_facility_code: String,
    pub practice_name: String,
    pub practice_address: String,
    pub practice_city: String,
    pub practice_mobile_phone: String,
    pub email: String,
    pub office_name: String,
    pub office_address: String,
    pub office_city: String,
    pub office_phone: String,
    pub show_office_block: Option<String>,
    pub patient_no_next: String,
    /// Printed on the backup SOP (OPS-06, D-088).
    pub backup_offsite_provider: String,
    pub key_holders: String,
}

pub struct Settings {
    pub form: SettingsForm,
    pub patient_no_next: i32,
    pub privacy_notice_version: String,
    /// Highest number in use: the next one must be above it.
    pub highest_patient_no: i32,
}

pub async fn get(conn: &mut PgConnection) -> anyhow::Result<Settings> {
    let r = sqlx::query!("SELECT * FROM practice_settings WHERE id = 1")
        .fetch_one(&mut *conn)
        .await?;
    let highest = highest_patient_no(conn).await?;
    Ok(Settings {
        form: SettingsForm {
            dentist_name: r.dentist_name,
            sip_number: r.sip_number,
            str_number: r.str_number,
            bpjs_facility_code: r.bpjs_facility_code,
            practice_name: r.practice_name,
            practice_address: r.practice_address,
            practice_city: r.practice_city,
            practice_mobile_phone: r.practice_mobile_phone,
            email: r.email,
            office_name: r.office_name,
            office_address: r.office_address,
            office_city: r.office_city,
            office_phone: r.office_phone,
            show_office_block: r.show_office_block.then(|| "on".to_owned()),
            patient_no_next: r.patient_no_next.to_string(),
            backup_offsite_provider: r.backup_offsite_provider,
            key_holders: r.key_holders,
        },
        patient_no_next: r.patient_no_next,
        privacy_notice_version: r.privacy_notice_version,
        highest_patient_no: highest,
    })
}

/// True when a letterhead field every document needs is empty (D-091): the dentist's
/// name, the SIP number, the practice name or the practice address.
pub async fn letterhead_missing(conn: &mut PgConnection) -> anyhow::Result<bool> {
    Ok(sqlx::query_scalar!(
        r#"SELECT (btrim(dentist_name) = '' OR btrim(sip_number) = ''
                   OR btrim(practice_name) = '' OR btrim(practice_address) = '') AS "m!"
           FROM practice_settings WHERE id = 1"#
    )
    .fetch_one(conn)
    .await?)
}

async fn highest_patient_no(conn: &mut PgConnection) -> anyhow::Result<i32> {
    Ok(sqlx::query_scalar!(
        r#"SELECT COALESCE(max(substr(patient_no, 3)::int), 0) AS "n!" FROM patient"#
    )
    .fetch_one(conn)
    .await?)
}

pub enum SaveOutcome {
    Saved,
    Unchanged,
    Invalid(Vec<(&'static str, &'static str)>),
}

fn clean(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Admin saves the settings; the audit entry lists the changed field names.
/// The logo's stored file: (sha-256 key, MIME type).
pub async fn logo(conn: &mut PgConnection) -> anyhow::Result<Option<(String, String)>> {
    let r = sqlx::query!("SELECT logo_storage_key, logo_mime FROM practice_settings WHERE id = 1")
        .fetch_one(conn)
        .await?;
    Ok(r.logo_storage_key.zip(r.logo_mime))
}

/// Sets (or with `None` removes) the clinic logo; audited.
pub async fn set_logo(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    logo: Option<(&str, &str)>,
) -> anyhow::Result<()> {
    anyhow::ensure!(actor.is_admin(), "only Admin changes settings");
    sqlx::query!(
        "UPDATE practice_settings SET logo_storage_key = $1, logo_mime = $2 WHERE id = 1",
        logo.map(|l| l.0),
        logo.map(|l| l.1)
    )
    .execute(&mut *conn)
    .await?;
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Update))
        .entity("practice_settings", Some(1));
    e.user_id = Some(actor.id);
    e.changed_fields = Some(vec!["logo".to_owned()]);
    audit::record(conn, &e).await?;
    Ok(())
}

pub async fn save(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    form: &SettingsForm,
) -> anyhow::Result<SaveOutcome> {
    anyhow::ensure!(actor.is_admin(), "only Admin changes settings");
    let current = sqlx::query_scalar!(
        "SELECT patient_no_next FROM practice_settings WHERE id = 1 FOR UPDATE"
    )
    .fetch_one(&mut *conn)
    .await?;
    let old = get(conn).await?;
    let mut f = SettingsForm {
        dentist_name: clean(&form.dentist_name),
        sip_number: clean(&form.sip_number),
        str_number: clean(&form.str_number),
        bpjs_facility_code: clean(&form.bpjs_facility_code),
        practice_name: clean(&form.practice_name),
        practice_address: clean(&form.practice_address),
        practice_city: clean(&form.practice_city),
        practice_mobile_phone: clean(&form.practice_mobile_phone),
        email: clean(&form.email),
        office_name: clean(&form.office_name),
        office_address: clean(&form.office_address),
        office_city: clean(&form.office_city),
        office_phone: clean(&form.office_phone),
        show_office_block: form.show_office_block.as_ref().map(|_| "on".to_owned()),
        patient_no_next: form.patient_no_next.trim().to_owned(),
        backup_offsite_provider: clean(&form.backup_offsite_provider),
        key_holders: clean(&form.key_holders),
    };
    let mut errs = vec![];
    let fields: [(&'static str, &String); 15] = [
        ("dentist_name", &f.dentist_name),
        ("sip_number", &f.sip_number),
        ("str_number", &f.str_number),
        ("bpjs_facility_code", &f.bpjs_facility_code),
        ("practice_name", &f.practice_name),
        ("practice_address", &f.practice_address),
        ("practice_city", &f.practice_city),
        ("practice_mobile_phone", &f.practice_mobile_phone),
        ("email", &f.email),
        ("office_name", &f.office_name),
        ("office_address", &f.office_address),
        ("office_city", &f.office_city),
        ("office_phone", &f.office_phone),
        ("backup_offsite_provider", &f.backup_offsite_provider),
        ("key_holders", &f.key_holders),
    ];
    for (name, v) in fields {
        if v.chars().count() > 300 {
            errs.push((name, "err-too-long"));
        }
    }
    if !f.email.is_empty() && !f.email.contains('@') {
        errs.push(("email", "err-email"));
    }
    let next = match f.patient_no_next.parse::<i32>() {
        Ok(n) if n < current => {
            errs.push(("patient_no_next", "err-patient-no-lower"));
            current
        }
        Ok(n) if n <= old.highest_patient_no => {
            errs.push(("patient_no_next", "err-patient-no-used"));
            current
        }
        Ok(n) => n,
        Err(_) => {
            errs.push(("patient_no_next", "err-number"));
            current
        }
    };
    if !errs.is_empty() {
        return Ok(SaveOutcome::Invalid(errs));
    }
    f.patient_no_next = next.to_string();
    let changed: Vec<String> = changed_fields(&old.form, &f);
    if changed.is_empty() {
        return Ok(SaveOutcome::Unchanged);
    }
    sqlx::query!(
        r#"UPDATE practice_settings SET dentist_name = $1, sip_number = $2, str_number = $3,
               bpjs_facility_code = $4, practice_name = $5, practice_address = $6,
               practice_city = $7, practice_mobile_phone = $8, email = $9, office_name = $10,
               office_address = $11, office_city = $12, office_phone = $13,
               show_office_block = $14, patient_no_next = $15, updated_at = now(),
               updated_by = $16, backup_offsite_provider = $17, key_holders = $18
           WHERE id = 1"#,
        f.dentist_name,
        f.sip_number,
        f.str_number,
        f.bpjs_facility_code,
        f.practice_name,
        f.practice_address,
        f.practice_city,
        f.practice_mobile_phone,
        f.email,
        f.office_name,
        f.office_address,
        f.office_city,
        f.office_phone,
        f.show_office_block.is_some(),
        next,
        actor.id,
        f.backup_offsite_provider,
        f.key_holders
    )
    .execute(&mut *conn)
    .await?;
    let mut e = client
        .stamp(AuditEntry::new(AuditAction::Update))
        .entity("practice_settings", Some(1));
    e.user_id = Some(actor.id);
    e.changed_fields = Some(changed);
    audit::record(conn, &e).await?;
    Ok(SaveOutcome::Saved)
}

fn changed_fields(a: &SettingsForm, b: &SettingsForm) -> Vec<String> {
    let pairs: [(&str, &String, &String); 16] = [
        ("dentist_name", &a.dentist_name, &b.dentist_name),
        ("sip_number", &a.sip_number, &b.sip_number),
        ("str_number", &a.str_number, &b.str_number),
        (
            "bpjs_facility_code",
            &a.bpjs_facility_code,
            &b.bpjs_facility_code,
        ),
        ("practice_name", &a.practice_name, &b.practice_name),
        ("practice_address", &a.practice_address, &b.practice_address),
        ("practice_city", &a.practice_city, &b.practice_city),
        (
            "practice_mobile_phone",
            &a.practice_mobile_phone,
            &b.practice_mobile_phone,
        ),
        ("email", &a.email, &b.email),
        ("office_name", &a.office_name, &b.office_name),
        ("office_address", &a.office_address, &b.office_address),
        ("office_city", &a.office_city, &b.office_city),
        ("office_phone", &a.office_phone, &b.office_phone),
        ("patient_no_next", &a.patient_no_next, &b.patient_no_next),
        (
            "backup_offsite_provider",
            &a.backup_offsite_provider,
            &b.backup_offsite_provider,
        ),
        ("key_holders", &a.key_holders, &b.key_holders),
    ];
    let mut out: Vec<String> = pairs
        .into_iter()
        .filter(|(_, x, y)| x != y)
        .map(|(n, _, _)| n.to_owned())
        .collect();
    if a.show_office_block.is_some() != b.show_office_block.is_some() {
        out.push("show_office_block".to_owned());
    }
    out
}
