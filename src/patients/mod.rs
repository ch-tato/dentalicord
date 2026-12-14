//! Patients (PAT-01–09, PAT-12): registration, identity versions, corrections, archive
//! and merge. Every change is audited (field names only) and writes one
//! `patient_upserted` outbox event in the same transaction (D-054).

pub mod allergies;
pub mod identity;
pub mod search;

use anyhow::{Context, bail};
use sqlx::PgConnection;
use time::OffsetDateTime;

use crate::audit::{self, AuditAction, AuditEntry};
use crate::auth::{ClientInfo, User};
use crate::crypto::Keyring;
use crate::outbox::{self, OutboxEvent};
use identity::{Identity, IdentityForm, Sealed, seal};

/// D-049: corrections later than this after the identity's first save need approval.
pub const CORRECTION_WINDOW_HOURS: i64 = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "identity_change", rename_all = "snake_case")]
pub enum IdentityChange {
    Create,
    Update,
    Correction,
}

impl IdentityChange {
    pub fn message_id(self) -> &'static str {
        match self {
            IdentityChange::Create => "change-create",
            IdentityChange::Update => "change-update",
            IdentityChange::Correction => "change-correction",
        }
    }
}

fn entry(actor: &User, client: &ClientInfo, action: AuditAction, patient_id: i64) -> AuditEntry {
    let mut e = client.stamp(AuditEntry::new(action));
    e.user_id = Some(actor.id);
    e.patient_id = Some(patient_id);
    e
}

struct NewVersion<'a> {
    patient_id: i64,
    kind: IdentityChange,
    identity: &'a Identity,
    reason: Option<&'a str>,
    created_by: i64,
    /// Set for a late correction: who approved it as facility head.
    approved_by: Option<i64>,
}

/// Inserts the next version and makes it current. Returns its id.
async fn insert_version(
    conn: &mut PgConnection,
    keys: &Keyring,
    v: NewVersion<'_>,
) -> anyhow::Result<i64> {
    let i = v.identity;
    let Sealed {
        nik,
        parent_nik,
        bpjs_no,
        phone,
        emergency_phone,
    } = seal(keys, i);
    let split = |x: Option<(Vec<u8>, Vec<u8>)>| match x {
        Some((a, b)) => (Some(a), Some(b)),
        None => (None, None),
    };
    let (nik_enc, nik_bidx) = split(nik);
    let (pnik_enc, pnik_bidx) = split(parent_nik);
    let (bpjs_enc, bpjs_bidx) = split(bpjs_no);
    let id = sqlx::query_scalar!(
        r#"INSERT INTO patient_version (
               patient_id, version_no, change_kind, is_late_correction,
               correction_approved_by, correction_approved_at,
               nik_enc, nik_bidx, parent_nik_enc, parent_nik_bidx, parent_nik_relationship,
               bpjs_no_enc, bpjs_no_bidx, bpjs_faskes_name, pronoun, full_name, sex,
               insurance_status, dob, dob_is_estimated, occupation, addr_street, addr_rt,
               addr_rw, addr_village_code, addr_postal_code, head_of_family_name,
               head_of_family_occupation, phone_enc, phone_bidx, emergency_name,
               emergency_relationship, emergency_phone_enc, emergency_phone_bidx,
               change_reason, created_by)
           VALUES ($1,
               (SELECT COALESCE(max(version_no), 0) + 1 FROM patient_version WHERE patient_id = $1),
               $2, $3, $4, CASE WHEN $4::bigint IS NULL THEN NULL ELSE now() END,
               $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20,
               $21, $22, $23, $24, $25, $26, $27, $28, $29, $30, $31, $32, $33, $34)
           RETURNING id"#,
        v.patient_id,
        v.kind as IdentityChange,
        v.approved_by.is_some(),
        v.approved_by,
        nik_enc,
        nik_bidx,
        pnik_enc,
        pnik_bidx,
        i.parent_rel as Option<identity::ParentRel>,
        bpjs_enc,
        bpjs_bidx,
        i.bpjs_faskes_name,
        i.pronoun as identity::Pronoun,
        i.full_name,
        i.sex as identity::Sex,
        i.insurance as identity::Insurance,
        i.dob,
        i.dob_is_estimated,
        i.occupation,
        i.addr_street,
        i.addr_rt,
        i.addr_rw,
        i.addr_village_code,
        i.addr_postal_code,
        i.head_of_family_name,
        i.head_of_family_occupation,
        phone.0,
        phone.1,
        i.emergency_name,
        i.emergency_relationship,
        emergency_phone.0,
        emergency_phone.1,
        v.reason,
        v.created_by,
    )
    .fetch_one(&mut *conn)
    .await?;
    sqlx::query!(
        "UPDATE patient SET current_version_id = $2, needs_completion = false WHERE id = $1",
        v.patient_id,
        id
    )
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

/// A stored version, decrypted into form fields (imported versions may have gaps).
pub struct StoredVersion {
    pub id: i64,
    pub patient_id: i64,
    pub version_no: i32,
    pub kind: IdentityChange,
    pub is_late_correction: bool,
    pub approved_by_name: Option<String>,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub created_by_name: Option<String>,
    pub form: IdentityForm,
}

fn dec(keys: &Keyring, column: &str, blob: Option<Vec<u8>>) -> anyhow::Result<String> {
    match blob {
        None => Ok(String::new()),
        Some(b) => Ok(keys
            .decrypt(&format!("patient_version.{column}"), &b)
            .map_err(|e| anyhow::anyhow!("patient_version.{column}: {e}"))?
            .to_string()),
    }
}

/// Loads and decrypts one version.
pub async fn load_version(
    conn: &mut PgConnection,
    keys: &Keyring,
    version_id: i64,
) -> anyhow::Result<Option<StoredVersion>> {
    let Some(r) = sqlx::query!(
        r#"SELECT v.id, v.patient_id, v.version_no, v.change_kind AS "kind: IdentityChange",
                  v.is_late_correction, ua.display_name AS "approved_by_name?",
                  v.change_reason, v.created_at, uc.display_name AS "created_by_name?",
                  v.nik_enc, v.parent_nik_enc,
                  v.parent_nik_relationship AS "parent_rel: identity::ParentRel",
                  v.bpjs_no_enc, v.bpjs_faskes_name, v.pronoun AS "pronoun: identity::Pronoun",
                  v.full_name, v.sex AS "sex: identity::Sex",
                  v.insurance_status AS "insurance: identity::Insurance", v.dob,
                  v.dob_is_estimated, v.occupation, v.addr_street, v.addr_rt, v.addr_rw,
                  v.addr_village_code, v.addr_postal_code, v.head_of_family_name,
                  v.head_of_family_occupation, v.phone_enc, v.emergency_name,
                  v.emergency_relationship, v.emergency_phone_enc
           FROM patient_version v
           LEFT JOIN app_user ua ON ua.id = v.correction_approved_by
           LEFT JOIN app_user uc ON uc.id = v.created_by
           WHERE v.id = $1"#,
        version_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let village = r.addr_village_code.clone().unwrap_or_default();
    let mut parts = village.split('.');
    let p = parts.next().unwrap_or_default().to_owned();
    let rg = parts.next().map(|x| format!("{p}.{x}")).unwrap_or_default();
    let d = parts
        .next()
        .map(|x| format!("{rg}.{x}"))
        .unwrap_or_default();
    let form = IdentityForm {
        nik: dec(keys, "nik_enc", r.nik_enc)?,
        parent_nik: dec(keys, "parent_nik_enc", r.parent_nik_enc)?,
        parent_rel: r
            .parent_rel
            .map(|x| x.code().to_owned())
            .unwrap_or_default(),
        bpjs_no: dec(keys, "bpjs_no_enc", r.bpjs_no_enc)?,
        bpjs_faskes_name: r.bpjs_faskes_name.unwrap_or_default(),
        pronoun: r.pronoun.map(|x| x.code().to_owned()).unwrap_or_default(),
        full_name: r.full_name,
        sex: r.sex.map(|x| x.code().to_owned()).unwrap_or_default(),
        insurance: r.insurance.map(|x| x.code().to_owned()).unwrap_or_default(),
        dob: r.dob.map(|x| x.to_string()).unwrap_or_default(),
        age_years: String::new(),
        dob_is_estimated: r.dob_is_estimated.then(|| "on".to_owned()),
        occupation: r.occupation.unwrap_or_default(),
        addr_street: r.addr_street.unwrap_or_default(),
        addr_rt: r.addr_rt.unwrap_or_default(),
        addr_rw: r.addr_rw.unwrap_or_default(),
        province: if village.is_empty() { String::new() } else { p },
        regency: rg,
        district: d,
        addr_village_code: village,
        addr_postal_code: r.addr_postal_code.unwrap_or_default(),
        head_of_family_name: r.head_of_family_name.unwrap_or_default(),
        head_of_family_occupation: r.head_of_family_occupation.unwrap_or_default(),
        phone: dec(keys, "phone_enc", r.phone_enc)?,
        emergency_name: r.emergency_name.unwrap_or_default(),
        emergency_relationship: r.emergency_relationship.unwrap_or_default(),
        emergency_phone: dec(keys, "emergency_phone_enc", r.emergency_phone_enc)?,
    };
    Ok(Some(StoredVersion {
        id: r.id,
        patient_id: r.patient_id,
        version_no: r.version_no,
        kind: r.kind,
        is_late_correction: r.is_late_correction,
        approved_by_name: r.approved_by_name,
        reason: r.change_reason,
        created_at: r.created_at,
        created_by_name: r.created_by_name,
        form,
    }))
}

/// Registers a patient (PAT-01) with the privacy notice recorded as given (PAT-04).
/// The caller has already run the duplicate check (PAT-02). Returns `(id, patient_no)`.
pub async fn create(
    conn: &mut PgConnection,
    keys: &Keyring,
    actor: &User,
    client: &ClientInfo,
    identity: &Identity,
) -> anyhow::Result<(i64, String)> {
    let s = sqlx::query!(
        "SELECT patient_no_next, privacy_notice_version FROM practice_settings WHERE id = 1 FOR UPDATE"
    )
    .fetch_one(&mut *conn)
    .await?;
    // Skip numbers already taken (imported legacy numbers): never reuse one (SR-01).
    let mut n = s.patient_no_next;
    loop {
        let taken = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT FROM patient WHERE patient_no = $1) AS "e!""#,
            format!("P_{n}")
        )
        .fetch_one(&mut *conn)
        .await?;
        if !taken {
            break;
        }
        n = n.checked_add(1).context("patient number overflow")?;
    }
    let patient_no = format!("P_{n}");
    sqlx::query!(
        "UPDATE practice_settings SET patient_no_next = $1 WHERE id = 1",
        n.checked_add(1).context("patient number overflow")?
    )
    .execute(&mut *conn)
    .await?;
    let id = sqlx::query_scalar!(
        r#"INSERT INTO patient (patient_no, privacy_consent_at, privacy_consent_by,
                                privacy_notice_version, created_by)
           VALUES ($1, now(), $2, $3, $2) RETURNING id"#,
        patient_no,
        actor.id,
        s.privacy_notice_version
    )
    .fetch_one(&mut *conn)
    .await?;
    insert_version(
        conn,
        keys,
        NewVersion {
            patient_id: id,
            kind: IdentityChange::Create,
            identity,
            reason: None,
            created_by: actor.id,
            approved_by: None,
        },
    )
    .await?;
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Create, id).entity("patient", Some(id)),
    )
    .await?;
    outbox::record(conn, OutboxEvent::PatientUpserted, id).await?;
    Ok((id, patient_no))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuplicateReason {
    Nik,
    Bpjs,
    NameDob,
}

impl DuplicateReason {
    pub fn message_id(self) -> &'static str {
        match self {
            DuplicateReason::Nik => "dup-nik",
            DuplicateReason::Bpjs => "dup-bpjs",
            DuplicateReason::NameDob => "dup-name-dob",
        }
    }
}

pub struct Duplicate {
    pub patient_id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub reasons: Vec<DuplicateReason>,
    pub archived: bool,
}

/// PAT-02: current identities with the same NIK, BPJS number, or name + DOB.
pub async fn find_duplicates(
    conn: &mut PgConnection,
    keys: &Keyring,
    i: &Identity,
    exclude: Option<i64>,
) -> anyhow::Result<Vec<Duplicate>> {
    let nik = i
        .nik
        .as_deref()
        .map(|n| keys.blind_index(identity::NIK_DOMAIN, &identity::normalize_digits(n)));
    let bpjs = i
        .bpjs_no
        .as_deref()
        .map(|n| keys.blind_index(identity::BPJS_DOMAIN, &identity::normalize_digits(n)));
    let rows = sqlx::query!(
        r#"SELECT p.id, p.patient_no, v.full_name, p.archived_at IS NOT NULL AS "archived!",
                  ($1::bytea IS NOT NULL AND v.nik_bidx = $1) AS "nik!",
                  ($2::bytea IS NOT NULL AND v.bpjs_no_bidx = $2) AS "bpjs!",
                  (lower(v.full_name) = lower($3) AND v.dob = $4) AS "name_dob!"
           FROM patient p JOIN patient_version v ON v.id = p.current_version_id
           WHERE p.merged_into_id IS NULL
             AND ($5::bigint IS NULL OR p.id <> $5)
             AND ((v.nik_bidx = $1) OR (v.bpjs_no_bidx = $2)
                  OR (lower(v.full_name) = lower($3) AND v.dob = $4))
           ORDER BY p.id
           LIMIT 20"#,
        nik,
        bpjs,
        i.full_name,
        i.dob,
        exclude
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let mut reasons = vec![];
            if r.nik {
                reasons.push(DuplicateReason::Nik);
            }
            if r.bpjs {
                reasons.push(DuplicateReason::Bpjs);
            }
            if r.name_dob {
                reasons.push(DuplicateReason::NameDob);
            }
            Duplicate {
                patient_id: r.id,
                patient_no: r.patient_no,
                full_name: r.full_name,
                reasons,
                archived: r.archived,
            }
        })
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditKind {
    Update,
    Correction,
}

pub struct Edit<'a> {
    pub kind: EditKind,
    pub reason: Option<&'a str>,
    /// The version the form was loaded from: a concurrent edit makes this one stale.
    pub base_version_id: i64,
    pub identity: &'a Identity,
    /// Admin confirms approving their own late correction as facility head (D-049).
    pub self_approve: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditOutcome {
    Saved {
        version_id: i64,
    },
    /// A late correction by Assistant, waiting for Admin.
    Pending {
        request_id: i64,
    },
    Unchanged,
    /// Someone saved another version since the form was loaded.
    Stale,
    /// A late correction by Admin without the facility-head confirmation.
    NeedsSelfApproval,
    /// A correction without a reason.
    NeedsReason,
    /// A pending correction exists; it must be decided first.
    PendingExists,
    Archived,
    NotFound,
}

/// PAT-03: an identity update (no time limit) or correction (2×24 h window, D-049).
pub async fn edit(
    conn: &mut PgConnection,
    keys: &Keyring,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    e: Edit<'_>,
) -> anyhow::Result<EditOutcome> {
    let reason = e.reason.map(str::trim).filter(|r| !r.is_empty());
    if e.kind == EditKind::Correction && reason.is_none() {
        return Ok(EditOutcome::NeedsReason);
    }
    let Some(p) = sqlx::query!(
        r#"SELECT current_version_id, archived_at IS NOT NULL AS "archived!",
                  now() - created_at > make_interval(hours => $2) AS "late!"
           FROM patient WHERE id = $1 FOR UPDATE"#,
        patient_id,
        i32::try_from(CORRECTION_WINDOW_HOURS)?
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(EditOutcome::NotFound);
    };
    if p.archived {
        return Ok(EditOutcome::Archived);
    }
    let current = p.current_version_id.context("patient without a version")?;
    if current != e.base_version_id {
        return Ok(EditOutcome::Stale);
    }
    let old = load_version(conn, keys, current)
        .await?
        .context("current version missing")?;
    let changed = identity::changed_fields(&old.form, &IdentityForm::from_identity(e.identity));
    if changed.is_empty() {
        return Ok(EditOutcome::Unchanged);
    }
    let pending = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM patient_correction_request
             WHERE patient_id = $1 AND status = 'pending') AS "e!""#,
        patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if pending {
        return Ok(EditOutcome::PendingExists);
    }

    let late = e.kind == EditKind::Correction && p.late;
    if late && !actor.is_admin() {
        let blob = keys.encrypt(
            "patient_correction_request.proposed_enc",
            &serde_json::to_string(e.identity)?,
        );
        let id = sqlx::query_scalar!(
            r#"INSERT INTO patient_correction_request
                   (patient_id, based_on_version_id, proposed_enc, changed_fields, reason,
                    requested_by)
               VALUES ($1, $2, $3, $4, $5, $6) RETURNING id"#,
            patient_id,
            current,
            blob,
            &changed,
            reason,
            actor.id
        )
        .fetch_one(&mut *conn)
        .await?;
        let mut a = entry(actor, client, AuditAction::Correct, patient_id)
            .entity("patient_correction_request", Some(id))
            .reason(reason.unwrap_or_default());
        a.changed_fields = Some(changed);
        audit::record(conn, &a).await?;
        return Ok(EditOutcome::Pending { request_id: id });
    }
    if late && !e.self_approve {
        return Ok(EditOutcome::NeedsSelfApproval);
    }
    let version_id = insert_version(
        conn,
        keys,
        NewVersion {
            patient_id,
            kind: match e.kind {
                EditKind::Update => IdentityChange::Update,
                EditKind::Correction => IdentityChange::Correction,
            },
            identity: e.identity,
            reason,
            created_by: actor.id,
            approved_by: late.then_some(actor.id),
        },
    )
    .await?;
    let mut a = entry(
        actor,
        client,
        match e.kind {
            EditKind::Update => AuditAction::Update,
            EditKind::Correction => AuditAction::Correct,
        },
        patient_id,
    )
    .entity("patient_version", Some(version_id));
    a.changed_fields = Some(changed);
    a.reason = reason.map(str::to_owned);
    audit::record(conn, &a).await?;
    if late {
        audit::record(
            conn,
            &entry(actor, client, AuditAction::ApproveCorrection, patient_id)
                .entity("patient_version", Some(version_id))
                .reason("self-approval as facility head"),
        )
        .await?;
    }
    outbox::record(conn, OutboxEvent::PatientUpserted, patient_id).await?;
    Ok(EditOutcome::Saved { version_id })
}

pub struct CorrectionRequest {
    pub id: i64,
    pub patient_id: i64,
    pub patient_no: String,
    pub full_name: String,
    pub changed_fields: Vec<String>,
    pub reason: String,
    pub requested_at: OffsetDateTime,
    pub requested_by_name: String,
}

/// Pending late corrections (Admin's review list).
pub async fn pending_corrections(
    conn: &mut PgConnection,
    patient_id: Option<i64>,
) -> anyhow::Result<Vec<CorrectionRequest>> {
    Ok(sqlx::query!(
        r#"SELECT r.id, r.patient_id, p.patient_no, v.full_name, r.changed_fields, r.reason,
                  r.requested_at, u.display_name
           FROM patient_correction_request r
           JOIN patient p ON p.id = r.patient_id
           JOIN patient_version v ON v.id = p.current_version_id
           JOIN app_user u ON u.id = r.requested_by
           WHERE r.status = 'pending' AND ($1::bigint IS NULL OR r.patient_id = $1)
           ORDER BY r.requested_at"#,
        patient_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| CorrectionRequest {
        id: r.id,
        patient_id: r.patient_id,
        patient_no: r.patient_no,
        full_name: r.full_name,
        changed_fields: r.changed_fields,
        reason: r.reason,
        requested_at: r.requested_at,
        requested_by_name: r.display_name,
    })
    .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewOutcome {
    Approved {
        version_id: i64,
    },
    Rejected,
    /// The identity changed since the request; it can only be rejected.
    Stale,
    NotPending,
}

/// Admin approves (as facility head) or rejects a pending late correction (D-049).
pub async fn review_correction(
    conn: &mut PgConnection,
    keys: &Keyring,
    actor: &User,
    client: &ClientInfo,
    request_id: i64,
    approve: bool,
) -> anyhow::Result<ReviewOutcome> {
    if !actor.is_admin() {
        bail!("only Admin reviews corrections");
    }
    let Some(r) = sqlx::query!(
        r#"SELECT patient_id, based_on_version_id, proposed_enc, changed_fields, reason,
                  requested_by
           FROM patient_correction_request WHERE id = $1 AND status = 'pending' FOR UPDATE"#,
        request_id
    )
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(ReviewOutcome::NotPending);
    };
    let current = sqlx::query_scalar!(
        "SELECT current_version_id FROM patient WHERE id = $1 FOR UPDATE",
        r.patient_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if approve && current != Some(r.based_on_version_id) {
        return Ok(ReviewOutcome::Stale);
    }
    if !approve {
        sqlx::query!(
            r#"UPDATE patient_correction_request
               SET status = 'rejected', reviewed_at = now(), reviewed_by = $2 WHERE id = $1"#,
            request_id,
            actor.id
        )
        .execute(&mut *conn)
        .await?;
        audit::record(
            conn,
            &entry(actor, client, AuditAction::Reject, r.patient_id)
                .entity("patient_correction_request", Some(request_id)),
        )
        .await?;
        return Ok(ReviewOutcome::Rejected);
    }
    let json = keys
        .decrypt("patient_correction_request.proposed_enc", &r.proposed_enc)
        .map_err(|e| anyhow::anyhow!("patient_correction_request.proposed_enc: {e}"))?;
    let identity: Identity = serde_json::from_str(&json)?;
    let version_id = insert_version(
        conn,
        keys,
        NewVersion {
            patient_id: r.patient_id,
            kind: IdentityChange::Correction,
            identity: &identity,
            reason: Some(&r.reason),
            created_by: r.requested_by,
            approved_by: Some(actor.id),
        },
    )
    .await?;
    sqlx::query!(
        r#"UPDATE patient_correction_request
           SET status = 'approved', reviewed_at = now(), reviewed_by = $2, result_version_id = $3
           WHERE id = $1"#,
        request_id,
        actor.id,
        version_id
    )
    .execute(&mut *conn)
    .await?;
    let mut a = entry(actor, client, AuditAction::ApproveCorrection, r.patient_id)
        .entity("patient_version", Some(version_id));
    a.changed_fields = Some(r.changed_fields);
    audit::record(conn, &a).await?;
    outbox::record(conn, OutboxEvent::PatientUpserted, r.patient_id).await?;
    Ok(ReviewOutcome::Approved { version_id })
}

/// The patient row (without identity).
pub struct PatientRow {
    pub id: i64,
    pub patient_no: String,
    pub current_version_id: i64,
    pub needs_completion: bool,
    pub privacy_consent_at: Option<OffsetDateTime>,
    pub privacy_notice_version: Option<String>,
    pub archived_at: Option<OffsetDateTime>,
    pub archive_reason: Option<String>,
    pub merged_into_no: Option<String>,
    pub merged_into_id: Option<i64>,
    pub created_at: OffsetDateTime,
}

pub async fn by_id(conn: &mut PgConnection, id: i64) -> anyhow::Result<Option<PatientRow>> {
    Ok(sqlx::query!(
        r#"SELECT p.id, p.patient_no, p.current_version_id AS "current_version_id!",
                  p.needs_completion, p.privacy_consent_at, p.privacy_notice_version,
                  p.archived_at, p.archive_reason, p.merged_into_id, m.patient_no AS "merged_into_no?",
                  p.created_at
           FROM patient p LEFT JOIN patient m ON m.id = p.merged_into_id
           WHERE p.id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .map(|r| PatientRow {
        id: r.id,
        patient_no: r.patient_no,
        current_version_id: r.current_version_id,
        needs_completion: r.needs_completion,
        privacy_consent_at: r.privacy_consent_at,
        privacy_notice_version: r.privacy_notice_version,
        archived_at: r.archived_at,
        archive_reason: r.archive_reason,
        merged_into_no: r.merged_into_no,
        merged_into_id: r.merged_into_id,
        created_at: r.created_at,
    }))
}

/// Records a view of patient data (D-047). `entity` names what was opened.
pub async fn record_view(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    entity_type: &str,
    entity_id: Option<i64>,
) -> anyhow::Result<()> {
    audit::record(
        conn,
        &entry(actor, client, AuditAction::View, patient_id).entity(entity_type, entity_id),
    )
    .await?;
    Ok(())
}

pub struct VersionSummary {
    pub id: i64,
    pub version_no: i32,
    pub kind: IdentityChange,
    pub is_late_correction: bool,
    pub reason: Option<String>,
    pub created_at: OffsetDateTime,
    pub created_by_name: Option<String>,
    pub approved_by_name: Option<String>,
}

pub async fn versions(
    conn: &mut PgConnection,
    patient_id: i64,
) -> anyhow::Result<Vec<VersionSummary>> {
    Ok(sqlx::query!(
        r#"SELECT v.id, v.version_no, v.change_kind AS "kind: IdentityChange", v.is_late_correction,
                  v.change_reason, v.created_at, uc.display_name AS "created_by_name?",
                  ua.display_name AS "approved_by_name?"
           FROM patient_version v
           LEFT JOIN app_user uc ON uc.id = v.created_by
           LEFT JOIN app_user ua ON ua.id = v.correction_approved_by
           WHERE v.patient_id = $1 ORDER BY v.version_no DESC"#,
        patient_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| VersionSummary {
        id: r.id,
        version_no: r.version_no,
        kind: r.kind,
        is_late_correction: r.is_late_correction,
        reason: r.change_reason,
        created_at: r.created_at,
        created_by_name: r.created_by_name,
        approved_by_name: r.approved_by_name,
    })
    .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveOutcome {
    Done,
    NotFound,
    /// Already in the requested state, or merged (a merge is not undone by restore).
    NoChange,
    /// Merge: both patients are open in the same day's queue.
    QueueConflict,
    /// Merge: target is archived or the same patient.
    BadTarget,
}

/// PAT-08: archive (hide, restorable), Admin only.
pub async fn archive(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
    reason: &str,
) -> anyhow::Result<ArchiveOutcome> {
    if !actor.is_admin() {
        bail!("only Admin archives patients");
    }
    let n = sqlx::query!(
        r#"UPDATE patient SET archived_at = now(), archived_by = $2, archive_reason = $3
           WHERE id = $1 AND archived_at IS NULL"#,
        patient_id,
        actor.id,
        reason
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(match by_id(conn, patient_id).await? {
            None => ArchiveOutcome::NotFound,
            Some(_) => ArchiveOutcome::NoChange,
        });
    }
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Archive, patient_id)
            .entity("patient", Some(patient_id))
            .reason(reason),
    )
    .await?;
    Ok(ArchiveOutcome::Done)
}

/// PAT-08: restore an archived (not merged) patient.
pub async fn restore(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    patient_id: i64,
) -> anyhow::Result<ArchiveOutcome> {
    if !actor.is_admin() {
        bail!("only Admin restores patients");
    }
    let n = sqlx::query!(
        r#"UPDATE patient SET archived_at = NULL, archived_by = NULL, archive_reason = NULL
           WHERE id = $1 AND archived_at IS NOT NULL AND merged_into_id IS NULL"#,
        patient_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(match by_id(conn, patient_id).await? {
            None => ArchiveOutcome::NotFound,
            Some(_) => ArchiveOutcome::NoChange,
        });
    }
    audit::record(
        conn,
        &entry(actor, client, AuditAction::Restore, patient_id).entity("patient", Some(patient_id)),
    )
    .await?;
    Ok(ArchiveOutcome::Done)
}

/// PAT-08: merge a duplicate into the patient kept. The duplicate is archived with
/// `merged_into_id` and keeps its number (never reused); its queue entries move to the
/// kept patient. Visits move too once they exist (M3).
pub async fn merge(
    conn: &mut PgConnection,
    actor: &User,
    client: &ClientInfo,
    duplicate_id: i64,
    keep_id: i64,
    reason: &str,
) -> anyhow::Result<ArchiveOutcome> {
    if !actor.is_admin() {
        bail!("only Admin merges patients");
    }
    if duplicate_id == keep_id {
        return Ok(ArchiveOutcome::BadTarget);
    }
    // Lock both rows in id order.
    let rows = sqlx::query!(
        r#"SELECT id, archived_at IS NOT NULL AS "archived!" FROM patient
           WHERE id = ANY($1) ORDER BY id FOR UPDATE"#,
        &[duplicate_id, keep_id][..]
    )
    .fetch_all(&mut *conn)
    .await?;
    let dup = rows.iter().find(|r| r.id == duplicate_id);
    let keep = rows.iter().find(|r| r.id == keep_id);
    let (Some(dup), Some(keep)) = (dup, keep) else {
        return Ok(ArchiveOutcome::NotFound);
    };
    if keep.archived {
        return Ok(ArchiveOutcome::BadTarget);
    }
    if dup.archived {
        return Ok(ArchiveOutcome::NoChange);
    }
    let conflict = sqlx::query_scalar!(
        r#"SELECT EXISTS (
             SELECT FROM queue_entry a JOIN queue_entry b ON a.queue_date = b.queue_date
             WHERE a.patient_id = $1 AND b.patient_id = $2
               AND a.status NOT IN ('done', 'cancelled')
               AND b.status NOT IN ('done', 'cancelled')) AS "e!""#,
        duplicate_id,
        keep_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if conflict {
        return Ok(ArchiveOutcome::QueueConflict);
    }
    sqlx::query!(
        "UPDATE queue_entry SET patient_id = $2 WHERE patient_id = $1",
        duplicate_id,
        keep_id
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        r#"UPDATE patient SET archived_at = now(), archived_by = $2, archive_reason = $3,
                              merged_into_id = $4
           WHERE id = $1"#,
        duplicate_id,
        actor.id,
        reason,
        keep_id
    )
    .execute(&mut *conn)
    .await?;
    let mut a = entry(actor, client, AuditAction::Archive, duplicate_id)
        .entity("patient", Some(duplicate_id))
        .reason(reason);
    a.changed_fields = Some(vec!["merged_into_id".to_owned()]);
    audit::record(conn, &a).await?;
    let mut a = entry(actor, client, AuditAction::Update, keep_id)
        .entity("patient", Some(keep_id))
        .reason(reason);
    a.changed_fields = Some(vec!["merged_from".to_owned()]);
    audit::record(conn, &a).await?;
    Ok(ArchiveOutcome::Done)
}

/// Region names from village up: `[village, district, regency, province]`.
pub async fn region_path(
    conn: &mut PgConnection,
    village_code: &str,
) -> anyhow::Result<Vec<String>> {
    let mut out = vec![];
    let mut code = Some(village_code.to_owned());
    while let Some(c) = code {
        let Some(r) = sqlx::query!("SELECT name, parent_code FROM region WHERE code = $1", c)
            .fetch_optional(&mut *conn)
            .await?
        else {
            break;
        };
        out.push(r.name);
        code = r.parent_code;
    }
    Ok(out)
}
