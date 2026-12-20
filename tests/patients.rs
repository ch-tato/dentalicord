//! M2 acceptance criteria 1–8 and 11: registration, duplicates, identity versions,
//! corrections, search, encryption at rest, allergy banner and the outbox.
#![allow(clippy::unwrap_used)]

mod common;

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{
    Client, TestDb, VILLAGE, add_regions, add_user, admin_client, form_fields, form_from, state,
    user,
};
use dentalicord::auth::{ClientInfo, Role};
use dentalicord::dev::synth;
use dentalicord::patients::identity::{IdentityForm, seal, today_wib};
use dentalicord::patients::{self as pt, Edit, EditKind, EditOutcome, ReviewOutcome, search};
use dentalicord::web::AppState;

const PW: &str = "kopi susu di teras";

fn pairs<'a>(v: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    v.iter().map(|(k, x)| (*k, x.as_str())).collect()
}

async fn count(db: &TestDb, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&db.owner).await.unwrap()
}

fn dataset(n: usize, seed: u64) -> Vec<synth::Patient> {
    synth::generate(n, 0, seed).unwrap().patients
}

/// An adult synthetic patient (own NIK).
fn adult(seed: u64) -> IdentityForm {
    let p = dataset(40, seed)
        .into_iter()
        .find(|p| p.nik.is_some())
        .unwrap();
    form_from(&p)
}

async fn register(st: &AppState, actor: i64, db: &TestDb, f: &IdentityForm) -> (i64, String) {
    let i = f.validate(today_wib()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut tx = st.db.begin().await.unwrap();
    let r = pt::create(
        &mut tx,
        &st.keys,
        &user(db, actor).await,
        &ClientInfo::default(),
        &i,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    r
}

/// Criterion 1: every SR-03 field is required; NIK 16 and BPJS 13 digits; numbers come
/// from `practice_settings.patient_no_next` and skip taken numbers.
#[tokio::test]
async fn registration_requires_fields_and_numbers_patients() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    add_user(&db, "sari", Role::Assistant, PW, false).await;
    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    let r = c.get("/patients/new").await;
    assert_eq!(r.status, StatusCode::OK);
    // Required fields are explained (D-091); no error summary before a save.
    assert!(
        r.body.contains("Kolom bertanda bintang wajib diisi.")
            || r.body.contains("Fields marked with a star are required.")
    );
    assert!(!r.body.contains("data-error-summary"));

    // Nothing filled in: the form comes back with errors and nothing is saved.
    let r = c.post("/patients", &[]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("field-error"));
    // The summary that `app.js` fills with links to the fields.
    assert!(r.body.contains("data-error-summary"));
    assert!(r.body.contains(&format!(
        r#"<script src="/static/app.js?v={}" defer></script>"#,
        dentalicord::web::asset_version()
    )));
    let js = c.get("/static/app.js").await;
    assert_eq!(js.status, StatusCode::OK);
    assert!(js.body.contains("data-error-summary"));
    assert_eq!(count(&db, "SELECT count(*) FROM patient").await, 0);

    // Each required field on its own is refused.
    let good = adult(1);
    let fields = form_fields(&good);
    for drop in [
        "full_name",
        "pronoun",
        "sex",
        "dob",
        "insurance",
        "nik",
        "addr_street",
        "addr_village_code",
        "phone",
        "head_of_family_name",
        "head_of_family_occupation",
        "emergency_name",
        "emergency_relationship",
        "emergency_phone",
        "occupation",
    ] {
        let mut f: Vec<_> = pairs(&fields)
            .into_iter()
            .filter(|(k, _)| *k != drop)
            .collect();
        f.push(("privacy_consent", "1"));
        let r = c.post("/patients", &f).await;
        assert_eq!(r.status, StatusCode::OK, "{drop}");
        assert!(r.body.contains("field-error"), "{drop} should be required");
    }
    // Formats.
    for (field, value) in [
        ("nik", "12345"),
        ("bpjs_no", "123456789012"),
        ("phone", "0211234567"),
    ] {
        let mut f: Vec<_> = pairs(&fields)
            .into_iter()
            .filter(|(k, _)| *k != field)
            .collect();
        f.push((field, value));
        f.push(("privacy_consent", "1"));
        assert!(
            c.post("/patients", &f).await.body.contains("field-error"),
            "{field}"
        );
    }
    // Privacy consent is required too (PAT-04).
    assert!(
        c.post("/patients", &pairs(&fields))
            .await
            .body
            .contains("field-error")
    );
    assert_eq!(count(&db, "SELECT count(*) FROM patient").await, 0);

    // The next number comes from the settings; a taken number is skipped.
    sqlx::query("UPDATE practice_settings SET patient_no_next = 500")
        .execute(&db.owner)
        .await
        .unwrap();
    sqlx::query("INSERT INTO patient (patient_no, needs_completion) VALUES ('P_500', true)")
        .execute(&db.owner)
        .await
        .unwrap();
    let mut f = pairs(&fields);
    f.push(("privacy_consent", "1"));
    let r = c.post("/patients", &f).await;
    let loc = r.location.clone().unwrap();
    assert!(loc.starts_with("/patients/"), "{}", r.body.len());
    let page = c.get(&loc).await;
    assert!(page.body.contains("P_501"));
    let next: i32 = sqlx::query_scalar("SELECT patient_no_next FROM practice_settings")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(next, 502);
    let consent: (bool, Option<String>) = sqlx::query_as(
        "SELECT privacy_consent_at IS NOT NULL, privacy_notice_version FROM patient WHERE patient_no = 'P_501'",
    )
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(consent, (true, Some("draft-1".to_owned())));
    db.drop().await;
}

/// Criterion 2: a child without a NIK needs a parent's NIK and relationship; neither is
/// refused, except for an import flagged `needs_completion`.
#[tokio::test]
async fn child_needs_parent_nik() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let child = dataset(200, 2)
        .into_iter()
        .find(|p| p.nik.is_none())
        .unwrap();
    let mut f = form_from(&child);
    assert!(f.nik.is_empty() && !f.parent_nik.is_empty());

    let rel = std::mem::take(&mut f.parent_rel);
    assert!(f.validate(today_wib()).is_err(), "relationship is required");
    f.parent_rel = rel;
    let (id, _) = register(&st, sari, &db, &f).await;
    let stored: (bool, bool, String) = sqlx::query_as(
        "SELECT v.nik_bidx IS NULL, v.parent_nik_bidx IS NOT NULL, v.parent_nik_relationship::text
         FROM patient p JOIN patient_version v ON v.id = p.current_version_id WHERE p.id = $1",
    )
    .bind(id)
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert!(stored.0 && stored.1);

    f.parent_nik.clear();
    assert!(f.validate(today_wib()).is_err());

    // The database refuses a version with neither, unless the patient needs completion.
    let p: i64 =
        sqlx::query_scalar("INSERT INTO patient (patient_no) VALUES ('P_900') RETURNING id")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    let insert = "INSERT INTO patient_version (patient_id, version_no, change_kind, full_name)
                  VALUES ($1, 1, 'create', 'Tanpa NIK')";
    let err = sqlx::query(insert)
        .bind(p)
        .execute(&db.owner)
        .await
        .unwrap_err();
    assert_eq!(common::sqlstate(&err).as_deref(), Some("23514"));
    sqlx::query("UPDATE patient SET needs_completion = true WHERE id = $1")
        .bind(p)
        .execute(&db.owner)
        .await
        .unwrap();
    sqlx::query(insert)
        .bind(p)
        .execute(&db.owner)
        .await
        .unwrap();
    db.drop().await;
}

/// Criterion 3: the same NIK, BPJS number, or name + DOB shows the existing patient first.
#[tokio::test]
async fn duplicates_are_shown_before_saving() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let first = dataset(200, 3)
        .into_iter()
        .find(|p| p.nik.is_some() && p.bpjs_no.is_some())
        .unwrap();
    let f1 = form_from(&first);
    let (_, no) = register(&st, sari, &db, &f1).await;

    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    let other = adult(30);
    let cases: Vec<(&str, IdentityForm)> = vec![
        (
            "dup-nik",
            IdentityForm {
                nik: f1.nik.clone(),
                ..other.clone()
            },
        ),
        (
            "dup-bpjs",
            IdentityForm {
                bpjs_no: f1.bpjs_no.clone(),
                ..other.clone()
            },
        ),
        (
            "dup-name-dob",
            IdentityForm {
                full_name: f1.full_name.to_uppercase(),
                dob: f1.dob.clone(),
                ..other.clone()
            },
        ),
    ];
    for (why, f) in &cases {
        let owned = form_fields(f);
        let mut fields = pairs(&owned);
        fields.push(("privacy_consent", "1"));
        let r = c.post("/patients", &fields).await;
        assert_eq!(r.status, StatusCode::OK, "{why}");
        assert!(r.body.contains(&no), "{why}: existing patient not shown");
        assert!(r.body.contains("name=\"not_duplicate\""), "{why}");
        assert_eq!(count(&db, "SELECT count(*) FROM patient").await, 1, "{why}");
    }
    // Confirmed as a different person: saved.
    let owned = form_fields(&cases[2].1);
    let mut fields = pairs(&owned);
    fields.push(("privacy_consent", "1"));
    fields.push(("not_duplicate", "1"));
    assert!(c.post("/patients", &fields).await.location.is_some());
    assert_eq!(count(&db, "SELECT count(*) FROM patient").await, 2);
    db.drop().await;
}

/// Criterion 4: an edit creates a new version; Admin sees the previous one; the audit log
/// has field names only.
#[tokio::test]
async fn edits_create_versions_and_audit_field_names() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let f = adult(4);
    let (id, _) = register(&st, sari, &db, &f).await;
    let v1: i64 = sqlx::query_scalar("SELECT current_version_id FROM patient WHERE id = $1")
        .bind(id)
        .fetch_one(&db.owner)
        .await
        .unwrap();

    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    assert_eq!(
        c.get(&format!("/patients/{id}/edit")).await.status,
        StatusCode::OK
    );
    let new_phone = "081299887766";
    let mut fields = form_fields(&f);
    for (k, v) in &mut fields {
        if *k == "phone" {
            *v = new_phone.to_owned();
        }
        if *k == "addr_street" {
            *v = "Jl. Baru 2".to_owned();
        }
    }
    let mut post = pairs(&fields);
    let v1s = v1.to_string();
    post.extend([("kind", "update"), ("base_version_id", v1s.as_str())]);
    let r = c.post(&format!("/patients/{id}/edit"), &post).await;
    assert!(
        r.redirects_to(&format!("/patients/{id}?msg=saved")),
        "{:?}",
        r.location
    );
    assert_eq!(count(&db, "SELECT count(*) FROM patient_version").await, 2);

    // The same form again is stale (based on version 1).
    let r = c.post(&format!("/patients/{id}/edit"), &post).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(count(&db, "SELECT count(*) FROM patient_version").await, 2);

    // Assistant cannot open the history; Admin can, including the old phone number.
    assert_eq!(
        c.get(&format!("/patients/{id}/versions")).await.status,
        StatusCode::FORBIDDEN
    );
    let (mut a, _) = admin_client(&db, &st, "drg.ayu", PW).await;
    let list = a.get(&format!("/patients/{id}/versions")).await;
    assert_eq!(list.status, StatusCode::OK);
    let old = a.get(&format!("/patients/{id}/versions/{v1}")).await;
    assert!(old.body.contains(&f.phone));
    assert!(!old.body.contains(new_phone));

    let changed: Vec<Option<serde_json::Value>> = sqlx::query_scalar(
        "SELECT changed_fields FROM audit_log WHERE action = 'update' AND entity_type = 'patient_version'",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    assert_eq!(
        changed,
        vec![Some(serde_json::json!(["addr_street", "phone"]))]
    );
    let audit_text: String = sqlx::query_scalar("SELECT string_agg(a::text, ' ') FROM audit_log a")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    for v in [new_phone, f.phone.as_str(), f.nik.as_str(), "Jl. Baru 2"] {
        assert!(!audit_text.contains(v), "audit log holds a value");
    }
    // Viewing the old version was audited.
    assert!(count(&db, "SELECT count(*) FROM audit_log WHERE action = 'view' AND entity_type = 'patient_version'").await >= 1);
    db.drop().await;
}

async fn backdate(db: &TestDb, id: i64, hours: i32) {
    sqlx::query("UPDATE patient SET created_at = now() - make_interval(hours => $2) WHERE id = $1")
        .bind(id)
        .bind(hours)
        .execute(&db.owner)
        .await
        .unwrap();
}

async fn current(db: &TestDb, id: i64) -> i64 {
    sqlx::query_scalar("SELECT current_version_id FROM patient WHERE id = $1")
        .bind(id)
        .fetch_one(&db.owner)
        .await
        .unwrap()
}

/// Criterion 5 (time mocked by backdating the first save): a correction at 47 h saves
/// with its reason; at 49 h an Assistant's waits for Admin; updates have no limit.
#[tokio::test]
async fn correction_window_is_two_days() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari_id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let ayu_id = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let (sari, ayu) = (user(&db, sari_id).await, user(&db, ayu_id).await);
    let cl = ClientInfo::default();
    let f = adult(5);
    let (id, _) = register(&st, sari_id, &db, &f).await;

    let run = |kind,
               who: &dentalicord::auth::User,
               name: &str,
               reason: Option<&'static str>,
               self_approve,
               base| {
        let mut g = f.clone();
        g.full_name = name.to_owned();
        try_edit(
            st.clone(),
            who.clone(),
            id,
            kind,
            base,
            g,
            reason,
            self_approve,
        )
    };

    backdate(&db, id, 47).await;
    let base = current(&db, id).await;
    assert_eq!(
        run(EditKind::Correction, &sari, "Nama Satu", None, false, base).await,
        EditOutcome::NeedsReason
    );
    assert!(matches!(
        run(
            EditKind::Correction,
            &sari,
            "Nama Satu",
            Some("salah ketik"),
            false,
            base
        )
        .await,
        EditOutcome::Saved { .. }
    ));

    backdate(&db, id, 49).await;
    let base = current(&db, id).await;
    let out = run(
        EditKind::Correction,
        &sari,
        "Nama Dua",
        Some("salah ketik"),
        false,
        base,
    )
    .await;
    let EditOutcome::Pending { request_id } = out else {
        panic!("{out:?}")
    };
    assert_eq!(
        current(&db, id).await,
        base,
        "pending correction must not apply"
    );
    // Further edits wait for the decision.
    assert_eq!(
        run(EditKind::Update, &sari, "Nama Tiga", None, false, base).await,
        EditOutcome::PendingExists
    );
    let mut tx = st.db.begin().await.unwrap();
    let r = pt::review_correction(&mut tx, &st.keys, &ayu, &cl, request_id, true)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let ReviewOutcome::Approved { version_id } = r else {
        panic!("{r:?}")
    };
    let row: (bool, Option<i64>, i64, String) = sqlx::query_as(
        "SELECT is_late_correction, correction_approved_by, created_by, full_name FROM patient_version WHERE id = $1",
    )
    .bind(version_id)
    .fetch_one(&db.owner)
    .await
    .unwrap();
    assert_eq!(row, (true, Some(ayu_id), sari_id, "Nama Dua".to_owned()));

    // An update has no time limit.
    let base = current(&db, id).await;
    assert!(matches!(
        run(EditKind::Update, &sari, "Nama Empat", None, false, base).await,
        EditOutcome::Saved { .. }
    ));
    // Admin's own late correction needs the facility-head confirmation.
    let base = current(&db, id).await;
    assert_eq!(
        run(
            EditKind::Correction,
            &ayu,
            "Nama Lima",
            Some("salah"),
            false,
            base
        )
        .await,
        EditOutcome::NeedsSelfApproval
    );
    let out = run(
        EditKind::Correction,
        &ayu,
        "Nama Lima",
        Some("salah"),
        true,
        base,
    )
    .await;
    let EditOutcome::Saved { version_id } = out else {
        panic!("{out:?}")
    };
    let approver: Option<i64> =
        sqlx::query_scalar("SELECT correction_approved_by FROM patient_version WHERE id = $1")
            .bind(version_id)
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(approver, Some(ayu_id));
    // A rejected request changes nothing.
    let base = current(&db, id).await;
    let out = run(
        EditKind::Correction,
        &sari,
        "Nama Enam",
        Some("salah"),
        false,
        base,
    )
    .await;
    let EditOutcome::Pending { request_id } = out else {
        panic!("{out:?}")
    };
    let mut tx = st.db.begin().await.unwrap();
    assert_eq!(
        pt::review_correction(&mut tx, &st.keys, &ayu, &cl, request_id, false)
            .await
            .unwrap(),
        ReviewOutcome::Rejected
    );
    tx.commit().await.unwrap();
    assert_eq!(current(&db, id).await, base);
    // Versions cannot be changed or deleted, not even by the owner role.
    let err = sqlx::query("UPDATE patient_version SET full_name = 'x' WHERE id = $1")
        .bind(base)
        .execute(&db.owner)
        .await
        .unwrap_err();
    assert!(common::sqlstate(&err).is_some());
    assert!(
        sqlx::query("DELETE FROM patient_version")
            .execute(&db.owner)
            .await
            .is_err()
    );
    db.drop().await;
}

#[allow(clippy::too_many_arguments)]
async fn try_edit(
    st: AppState,
    who: dentalicord::auth::User,
    id: i64,
    kind: EditKind,
    base: i64,
    f: IdentityForm,
    reason: Option<&'static str>,
    self_approve: bool,
) -> EditOutcome {
    let i = f.validate(today_wib()).unwrap();
    let mut tx = st.db.begin().await.unwrap();
    let out = pt::edit(
        &mut tx,
        &st.keys,
        &who,
        &ClientInfo::default(),
        id,
        Edit {
            kind,
            reason,
            base_version_id: base,
            identity: &i,
            self_approve,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    out
}

/// Bulk-inserts synthetic patients the way the app stores them (encrypted + indexed).
async fn bulk_insert(db: &TestDb, st: &AppState, people: &[synth::Patient]) {
    let mut tx = db.owner.begin().await.unwrap();
    for (n, p) in people.iter().enumerate() {
        let i = form_from(p).validate(today_wib()).unwrap();
        let s = seal(&st.keys, &i);
        let pid: i64 =
            sqlx::query_scalar("INSERT INTO patient (patient_no) VALUES ($1) RETURNING id")
                .bind(format!("P_{}", n + 1))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let split =
            |x: Option<(Vec<u8>, Vec<u8>)>| x.map_or((None, None), |(a, b)| (Some(a), Some(b)));
        let (ne, nb) = split(s.nik);
        let (pe, pb) = split(s.parent_nik);
        let (be, bb) = split(s.bpjs_no);
        let vid: i64 = sqlx::query_scalar(
            "INSERT INTO patient_version (patient_id, version_no, change_kind, nik_enc, nik_bidx,
                 parent_nik_enc, parent_nik_bidx, parent_nik_relationship, bpjs_no_enc, bpjs_no_bidx,
                 pronoun, full_name, sex, insurance_status, dob, dob_is_estimated, occupation,
                 addr_street, addr_village_code, head_of_family_name, head_of_family_occupation,
                 phone_enc, phone_bidx, emergency_name, emergency_relationship,
                 emergency_phone_enc, emergency_phone_bidx)
             VALUES ($1, 1, 'create', $2, $3, $4, $5, $6::parent_relationship, $7, $8,
                 $9::pronoun, $10, $11::sex, $12::insurance_status, $13, $14, $15, $16, $17, $18, $19,
                 $20, $21, $22, $23, $24, $25) RETURNING id",
        )
        .bind(pid)
        .bind(ne)
        .bind(nb)
        .bind(pe)
        .bind(pb)
        .bind(i.parent_rel.map(|r| r.code()))
        .bind(be)
        .bind(bb)
        .bind(i.pronoun.code())
        .bind(&i.full_name)
        .bind(i.sex.code())
        .bind(i.insurance.code())
        .bind(i.dob)
        .bind(i.dob_is_estimated)
        .bind(&i.occupation)
        .bind(&i.addr_street)
        .bind(&i.addr_village_code)
        .bind(&i.head_of_family_name)
        .bind(&i.head_of_family_occupation)
        .bind(&s.phone.0)
        .bind(&s.phone.1)
        .bind(&i.emergency_name)
        .bind(&i.emergency_relationship)
        .bind(&s.emergency_phone.0)
        .bind(&s.emergency_phone.1)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query("UPDATE patient SET current_version_id = $2 WHERE id = $1")
            .bind(pid)
            .bind(vid)
            .execute(&mut *tx)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    sqlx::query("ANALYZE").execute(&db.owner).await.unwrap();
}

/// Criterion 6: search by number, name fragment (one typo), DOB, and exact phone, NIK
/// and BPJS number, each under 100 ms with 10,000 synthetic patients.
#[tokio::test]
async fn search_is_fast_with_ten_thousand_patients() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let people = dataset(10_000, 6);
    bulk_insert(&db, &st, &people).await;

    let target_idx = people
        .iter()
        .position(|p| {
            let w: Vec<&str> = p.full_name.split(' ').collect();
            p.nik.is_some()
                && p.bpjs_no.is_some()
                && w.len() >= 2
                && w[0].len() >= 4
                && w[1].len() >= 4
        })
        .unwrap();
    let t = &people[target_idx];
    let no = format!("P_{}", target_idx + 1);
    // What a user types: first name and the start of the surname.
    let words: Vec<String> = t
        .full_name
        .to_lowercase()
        .split(' ')
        .map(str::to_owned)
        .collect();
    let first = format!("{} {}", words[0], &words[1][..4]);
    // One typo in the first name.
    let mut typo: Vec<char> = first.chars().collect();
    typo[1] = if typo[1] == 'x' { 'y' } else { 'x' };
    let typo: String = typo.into_iter().collect();
    let dob = format!(
        "{:02}/{:02}/{}",
        t.dob.day(),
        u8::from(t.dob.month()),
        t.dob.year()
    );
    let phone_spaced = format!("{} {} {}", &t.phone[..4], &t.phone[4..8], &t.phone[8..]);
    let queries = [
        ("patient number", no.clone()),
        ("name fragment", first.clone()),
        ("name with typo", typo),
        ("dob", dob),
        ("phone", phone_spaced),
        ("nik", t.nik.clone().unwrap()),
        ("bpjs", t.bpjs_no.clone().unwrap()),
    ];
    let mut conn = st.db.acquire().await.unwrap();
    for (what, q) in &queries {
        // Warm-up, then the best of three.
        search::search(&mut conn, &st.keys, q, false).await.unwrap();
        let mut best = Duration::MAX;
        let mut hits = vec![];
        for _ in 0..3 {
            let t0 = Instant::now();
            hits = search::search(&mut conn, &st.keys, q, false).await.unwrap();
            best = best.min(t0.elapsed());
        }
        assert!(
            hits.iter().any(|h| h.patient_no == no),
            "{what}: target not found among {} hits",
            hits.len()
        );
        assert!(best < Duration::from_millis(100), "{what}: {best:?}");
        eprintln!("search {what}: {best:?}, {} hits", hits.len());
    }
    // Exact identifiers do not match partially.
    let nik = t.nik.clone().unwrap();
    assert!(
        search::search(&mut conn, &st.keys, &nik[..15], false)
            .await
            .unwrap()
            .iter()
            .all(|h| h.patient_no != no)
    );
    drop(conn);
    db.drop().await;
}

/// Criterion 7: 100 synthetic NIK, BPJS and phone values appear nowhere in plaintext:
/// not in any table (text or bytes), nor in the logs.
#[tokio::test]
async fn identifiers_are_never_stored_in_plaintext() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let people = dataset(100, 7);
    let mut values: Vec<String> = vec![];
    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    for (n, p) in people.iter().enumerate() {
        let f = form_from(p);
        values.extend(
            [p.nik.clone(), p.parent_nik.clone(), p.bpjs_no.clone()]
                .into_iter()
                .flatten(),
        );
        values.push(p.phone.clone());
        values.push(p.emergency_contact_phone.clone());
        if n % 10 == 0 {
            // Through the web form, including a rejected attempt and an edit.
            let owned = form_fields(&f);
            let mut fields = pairs(&owned);
            c.post("/patients", &fields).await; // no consent: refused
            fields.push(("privacy_consent", "1"));
            fields.push(("not_duplicate", "1"));
            let r = c.post("/patients", &fields).await;
            assert!(r.location.is_some());
        } else {
            register(&st, sari, &db, &f).await;
        }
    }
    let mut tx = st.db.begin().await.unwrap();
    let hits = search::search(&mut tx, &st.keys, &people[3].phone, false)
        .await
        .unwrap();
    assert!(!hits.is_empty());
    tx.commit().await.unwrap();

    // Every column of every table: text columns as text, binary columns as raw bytes.
    let cols: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT table_name::text, column_name::text, data_type::text FROM information_schema.columns
         WHERE table_schema = 'public'",
    )
    .fetch_all(&db.owner)
    .await
    .unwrap();
    let mut scanned = 0;
    for (t, col, ty) in cols {
        if ty == "bytea" {
            let rows: Vec<Option<Vec<u8>>> =
                sqlx::query_scalar(sqlx::AssertSqlSafe(format!(r#"SELECT "{col}" FROM "{t}""#)))
                    .fetch_all(&db.owner)
                    .await
                    .unwrap();
            for b in rows.into_iter().flatten() {
                for v in &values {
                    assert!(!b.windows(v.len()).any(|w| w == v.as_bytes()), "{t}.{col}");
                }
            }
        } else {
            let rows: Vec<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{col}"::text FROM "{t}""#
            )))
            .fetch_all(&db.owner)
            .await
            .unwrap();
            for s in rows.into_iter().flatten() {
                for v in &values {
                    assert!(
                        !s.contains(v.as_str()),
                        "{t}.{col} holds a plaintext identifier"
                    );
                }
            }
        }
        scanned += 1;
    }
    assert!(scanned > 50);
    assert!(values.len() >= 300);
    db.drop().await;
}

async fn page(c: &mut Client, id: i64) -> String {
    c.get(&format!("/patients/{id}")).await.body
}

/// Criterion 8: an active allergy shows a banner for both roles; "no known allergies"
/// and "not asked" are shown differently.
#[tokio::test]
async fn allergy_banner_for_both_roles() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let (id, _) = register(&st, sari, &db, &adult(8)).await;
    let (id2, _) = register(&st, sari, &db, &adult(9)).await;
    let mut asst = Client::new(st.clone());
    asst.login("sari", PW).await;
    let (mut adm, _) = admin_client(&db, &st, "drg.ayu", PW).await;
    // Not asked yet.
    assert!(
        page(&mut asst, id)
            .await
            .contains("Alergi belum ditanyakan")
    );
    // Assistant cannot record allergies.
    assert_eq!(
        asst.post(
            &format!("/patients/{id}/allergies"),
            &[("allergen", "Amoksisilin")]
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    adm.post(
        &format!("/patients/{id}/allergies"),
        &[("allergen", "Amoksisilin"), ("reaction", "ruam")],
    )
    .await;
    for body in [page(&mut asst, id).await, page(&mut adm, id).await] {
        assert!(body.contains("alert danger"));
        assert!(body.contains("Amoksisilin"));
    }
    // Explicit "no known allergies" differs from "not asked".
    adm.post(
        &format!("/patients/{id2}/allergy-status"),
        &[("status", "none_known")],
    )
    .await;
    let b = page(&mut asst, id2).await;
    assert!(b.contains("Tidak ada alergi yang diketahui"));
    assert!(!b.contains("Alergi belum ditanyakan"));
    assert!(!b.contains("alert danger"));
    // Status cannot claim "none" while an allergy is active.
    adm.post(
        &format!("/patients/{id}/allergy-status"),
        &[("status", "none_known")],
    )
    .await;
    assert!(page(&mut asst, id).await.contains("alert danger"));
    db.drop().await;
}

/// Criterion 11: one outbox row per create or edit, in the same transaction.
#[tokio::test]
async fn outbox_rows_follow_patient_changes() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let actor = user(&db, sari).await;
    let f = adult(11);
    let (id, _) = register(&st, sari, &db, &f).await;
    let outbox = || {
        count(
            &db,
            "SELECT count(*) FROM outbox_event WHERE event = 'patient_upserted'",
        )
    };
    assert_eq!(outbox().await, 1);

    let mut g = f.clone();
    g.occupation = "Petani".into();
    let i = g.validate(today_wib()).unwrap();
    let base = current(&db, id).await;
    // Rolled back: no row.
    let mut tx = st.db.begin().await.unwrap();
    let out = pt::edit(
        &mut tx,
        &st.keys,
        &actor,
        &ClientInfo::default(),
        id,
        Edit {
            kind: EditKind::Update,
            reason: None,
            base_version_id: base,
            identity: &i,
            self_approve: false,
        },
    )
    .await
    .unwrap();
    assert!(matches!(out, EditOutcome::Saved { .. }));
    tx.rollback().await.unwrap();
    assert_eq!(outbox().await, 1);
    // Committed: exactly one more.
    let mut tx = st.db.begin().await.unwrap();
    pt::edit(
        &mut tx,
        &st.keys,
        &actor,
        &ClientInfo::default(),
        id,
        Edit {
            kind: EditKind::Update,
            reason: None,
            base_version_id: base,
            identity: &i,
            self_approve: false,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(outbox().await, 2);
    let entity: i64 =
        sqlx::query_scalar("SELECT entity_id FROM outbox_event ORDER BY id DESC LIMIT 1")
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(entity, id);
    let _ = VILLAGE;
    db.drop().await;
}

/// PAT-08: archive hides a patient from search and from Assistant; merge moves queue
/// entries and keeps the number.
#[tokio::test]
async fn archive_restore_and_merge() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari_id = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let ayu = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let (sari, admin) = (user(&db, sari_id).await, user(&db, ayu).await);
    let cl = ClientInfo::default();
    let f = adult(12);
    let (keep, _) = register(&st, sari_id, &db, &f).await;
    let (dup, dup_no) = register(&st, sari_id, &db, &adult(13)).await;

    let mut tx = st.db.begin().await.unwrap();
    assert!(
        pt::archive(&mut tx, &sari, &cl, dup, "x").await.is_err(),
        "Assistant cannot archive"
    );
    tx.rollback().await.unwrap();
    let mut tx = st.db.begin().await.unwrap();
    assert_eq!(
        pt::archive(&mut tx, &admin, &cl, dup, "test")
            .await
            .unwrap(),
        pt::ArchiveOutcome::Done
    );
    tx.commit().await.unwrap();
    let mut conn = st.db.acquire().await.unwrap();
    assert!(
        search::search(&mut conn, &st.keys, &dup_no, false)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        search::search(&mut conn, &st.keys, &dup_no, true)
            .await
            .unwrap()
            .len(),
        1
    );
    drop(conn);
    let mut tx = st.db.begin().await.unwrap();
    assert_eq!(
        pt::restore(&mut tx, &admin, &cl, dup).await.unwrap(),
        pt::ArchiveOutcome::Done
    );
    tx.commit().await.unwrap();

    // Both queued today: the merge waits; once one is cancelled, entries move.
    let today = today_wib();
    let mut tx = st.db.begin().await.unwrap();
    use dentalicord::patients::identity::Insurance;
    use dentalicord::queue::{self, Action, AddOutcome, Channel};
    let AddOutcome::Added { id: q1, .. } = queue::add(
        &mut tx,
        &sari,
        &cl,
        today,
        dup,
        Channel::Offline,
        Insurance::Umum,
    )
    .await
    .unwrap() else {
        panic!()
    };
    queue::add(
        &mut tx,
        &sari,
        &cl,
        today,
        keep,
        Channel::Offline,
        Insurance::Umum,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = st.db.begin().await.unwrap();
    assert_eq!(
        pt::merge(&mut tx, &admin, &cl, dup, keep, "dup")
            .await
            .unwrap(),
        pt::ArchiveOutcome::QueueConflict
    );
    tx.rollback().await.unwrap();
    let mut tx = st.db.begin().await.unwrap();
    queue::act(&mut tx, &sari, &cl, q1, Action::Cancel)
        .await
        .unwrap();
    assert_eq!(
        pt::merge(&mut tx, &admin, &cl, dup, keep, "dup")
            .await
            .unwrap(),
        pt::ArchiveOutcome::Done
    );
    tx.commit().await.unwrap();
    let moved: i64 = sqlx::query_scalar("SELECT patient_id FROM queue_entry WHERE id = $1")
        .bind(q1)
        .fetch_one(&db.owner)
        .await
        .unwrap();
    assert_eq!(moved, keep);
    let merged: (Option<i64>, String) =
        sqlx::query_as("SELECT merged_into_id, patient_no FROM patient WHERE id = $1")
            .bind(dup)
            .fetch_one(&db.owner)
            .await
            .unwrap();
    assert_eq!(merged, (Some(keep), dup_no));
    // A merged patient cannot be restored.
    let mut tx = st.db.begin().await.unwrap();
    assert_eq!(
        pt::restore(&mut tx, &admin, &cl, dup).await.unwrap(),
        pt::ArchiveOutcome::NoChange
    );
    tx.rollback().await.unwrap();
    db.drop().await;
}

/// D-050/D-067: key rotation re-encrypts patient identifiers and pending corrections;
/// search by identifier and decryption still work with the new keys.
#[tokio::test]
async fn key_rotation_covers_patient_identifiers() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let mut st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let f = adult(14);
    let (id, no) = register(&st, sari, &db, &f).await;
    backdate(&db, id, 72).await;
    let base = current(&db, id).await;
    let mut g = f.clone();
    g.full_name = "Nama Koreksi".into();
    let out = try_edit(
        st.clone(),
        user(&db, sari).await,
        id,
        EditKind::Correction,
        base,
        g,
        Some("salah"),
        false,
    )
    .await;
    assert!(matches!(out, EditOutcome::Pending { .. }));

    let mut keys = dentalicord::crypto::Keyring::generate();
    std::mem::swap(&mut keys, std::sync::Arc::get_mut(&mut st.keys).unwrap());
    // `keys` now holds the old ring: rotate it and re-encrypt everything.
    keys.rotate();
    let mut tx = db.owner.begin().await.unwrap();
    let n = dentalicord::crypto::reencrypt(&mut tx, &keys, dentalicord::crypto::ENCRYPTED_COLUMNS)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // NIK, BPJS number (if any), two phones, the pending correction.
    assert_eq!(n, 4 + u64::from(!f.bpjs_no.is_empty()));
    let st = AppState {
        db: st.db.clone(),
        keys: std::sync::Arc::new(keys),
        files: st.files.clone(),
    };
    let mut conn = st.db.acquire().await.unwrap();
    for q in [f.nik.as_str(), f.phone.as_str()] {
        let hits = search::search(&mut conn, &st.keys, q, false).await.unwrap();
        assert_eq!(
            hits.iter()
                .map(|h| h.patient_no.as_str())
                .collect::<Vec<_>>(),
            vec![no.as_str()]
        );
    }
    let v = pt::load_version(&mut conn, &st.keys, base)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v.form.nik, f.nik);
    drop(conn);
    // The pending correction still decrypts and applies.
    let rid: i64 = sqlx::query_scalar("SELECT id FROM patient_correction_request")
        .fetch_one(&db.owner)
        .await
        .unwrap();
    let ayu = add_user(&db, "drg.ayu", Role::Admin, PW, false).await;
    let mut tx = st.db.begin().await.unwrap();
    let r = pt::review_correction(
        &mut tx,
        &st.keys,
        &user(&db, ayu).await,
        &ClientInfo::default(),
        rid,
        true,
    )
    .await
    .unwrap();
    assert!(matches!(r, ReviewOutcome::Approved { .. }));
    tx.commit().await.unwrap();
    db.drop().await;
}

/// D-050: search terms (possibly a NIK, BPJS or phone number) are sent in the request
/// body, never in a URL that browsers and proxies keep.
#[tokio::test]
async fn search_terms_never_travel_in_the_url() {
    let db = TestDb::migrated().await;
    add_regions(&db).await;
    let st = state(&db);
    let sari = add_user(&db, "sari", Role::Assistant, PW, false).await;
    let f = adult(15);
    let (_, no) = register(&st, sari, &db, &f).await;
    let mut c = Client::new(st.clone());
    c.login("sari", PW).await;
    let page = c.get("/patients").await;
    assert!(page.body.contains(&no), "recent patients listed");
    assert!(
        page.body
            .contains(r#"method="post" action="/patients/search""#)
    );
    assert!(!page.body.contains("hx-get=\"/patients/results\""));
    for path in ["/patients/search", "/patients/results"] {
        let r = c.post(path, &[("q", f.nik.as_str())]).await;
        assert_eq!(r.status, StatusCode::OK, "{path}");
        assert!(r.body.contains(&no), "{path}");
    }
    // A term in the URL is ignored.
    let r = c.get(&format!("/patients?q={}", f.nik)).await;
    assert!(!r.body.contains(&f.nik));
    assert_ne!(
        c.get(&format!("/patients/results?q={}", f.nik))
            .await
            .status,
        StatusCode::OK
    );
    db.drop().await;
}
